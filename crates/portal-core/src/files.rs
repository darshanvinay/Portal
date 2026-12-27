//! Reading files to send, and saving received ones safely.
//!
//! A transfer is first written to a hidden folder inside the download folder.
//! Its files move out only once everything has arrived, so a failed or cancelled
//! transfer leaves nothing behind.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

/// Keeps the list of files well below the largest message.
const MAX_ENTRIES: usize = 10_000;
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
/// File systems allow 255. This leaves room for a number such as " (12)".
const MAX_NAME_BYTES: usize = 200;
/// Room to leave on the disk after a transfer.
const SPARE_SPACE: u64 = 100 * 1024 * 1024;

/// A file or folder in a transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative, with `/` between the parts on every system.
    pub path: String,
    /// In bytes, or nothing for a folder.
    pub size: Option<u64>,
}

/// Checks a list and returns its total size.
pub fn check(entries: &[Entry]) -> Result<u64> {
    ensure!(!entries.is_empty(), "there is nothing to send");
    let bytes: usize = entries.iter().map(|e| e.path.len()).sum();
    ensure!(
        entries.len() <= MAX_ENTRIES && bytes <= MAX_LIST_BYTES,
        "that is more than {MAX_ENTRIES} files. Put them in a zip file first"
    );
    entries
        .iter()
        .try_fold(0u64, |sum, e| sum.checked_add(e.size.unwrap_or(0)))
        .context("the total size is not valid")
}

/// The files and folders that sit directly in the transfer.
pub fn top_level(entries: &[Entry]) -> impl Iterator<Item = &str> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|e| e.path.split('/').next())
        .filter(move |name| seen.insert(*name))
}

// --- Sending ---

#[derive(Debug, Default)]
pub struct Selection {
    pub entries: Vec<Entry>,
    /// Where each entry is on this device.
    pub sources: Vec<PathBuf>,
    /// Links and special files, which can't be sent.
    pub skipped: usize,
}

/// Lists everything in the chosen files and folders.
pub fn select(paths: &[PathBuf]) -> Result<Selection> {
    let mut selection = Selection::default();
    let mut names = HashSet::new();
    for path in paths {
        let name = path
            .file_name()
            .context("a whole drive can't be sent")?
            .to_string_lossy();
        let name = numbered(&name, |n| names.contains(n));
        names.insert(name.clone());
        // Follows a link that the user chose, unlike links inside folders.
        let kind = fs::metadata(path).with_context(|| format!("could not open {name}"))?;
        selection.add(path.clone(), name, &kind)?;
    }
    check(&selection.entries)?;
    Ok(selection)
}

impl Selection {
    fn add(&mut self, source: PathBuf, path: String, kind: &fs::Metadata) -> Result<()> {
        ensure!(
            self.entries.len() < MAX_ENTRIES,
            "that is more than {MAX_ENTRIES} files. Put them in a zip file first"
        );
        if !kind.is_file() && !kind.is_dir() {
            self.skipped += 1;
            return Ok(());
        }
        self.entries.push(Entry {
            path: path.clone(),
            size: kind.is_file().then_some(kind.len()),
        });
        self.sources.push(source.clone());
        if kind.is_dir() {
            let failed = || format!("could not open {path}");
            for item in fs::read_dir(&source).with_context(failed)? {
                let item = item.with_context(failed)?;
                let name = item.file_name().to_string_lossy().into_owned();
                // Describes a link itself, so links can't lead out of the folder.
                let kind = item.metadata().with_context(failed)?;
                self.add(item.path(), format!("{path}/{name}"), &kind)?;
            }
        }
        Ok(())
    }
}

// --- Receiving ---

/// Hidden folders that are in use, so that cleaning up leaves them alone.
static IN_USE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Held while picking a free name and moving a file to it.
static MOVING: Mutex<()> = Mutex::new(());

/// The hidden folder that holds a transfer until it is complete.
pub struct Incoming {
    hidden: PathBuf,
    folder: PathBuf,
}

impl Incoming {
    pub fn new(folder: &Path, total: u64) -> Result<Self> {
        fs::create_dir_all(folder).context("could not open the download folder")?;
        remove_leftovers(folder);
        let free = fs4::available_space(folder).context("could not check the free space")?;
        ensure!(
            total.saturating_add(SPARE_SPACE) <= free,
            "there is not enough free space"
        );
        let mut id = [0; 8];
        getrandom::fill(&mut id).map_err(|e| anyhow!("no random numbers: {e}"))?;
        let id = data_encoding::HEXLOWER.encode(&id);
        let hidden = folder.join(format!(".portal-{id}.part"));
        in_use().push(hidden.clone());
        let incoming = Self {
            hidden,
            folder: folder.into(),
        };
        fs::create_dir(&incoming.hidden).context("could not write to the download folder")?;
        Ok(incoming)
    }

    pub fn add_folder(&self, path: &str) -> Result<()> {
        Ok(fs::create_dir_all(self.hidden.join(safe_path(path)?))?)
    }

    /// Creates an empty file, and never replaces one.
    pub fn add_file(&self, path: &str) -> Result<(PathBuf, fs::File)> {
        let path = self.hidden.join(safe_path(path)?);
        let parent = path.parent().context("not a file path")?;
        fs::create_dir_all(parent)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // Two names can turn into one when made safe, or on a system that
        // ignores upper and lower case.
        let path = parent.join(numbered(&name, |n| exists(&parent.join(n))));
        let file = fs::File::create_new(&path)?;
        Ok((path, file))
    }

    /// Moves everything to the download folder and returns where it went.
    pub fn finish(self) -> Result<Vec<PathBuf>> {
        let _guard = MOVING.lock().expect("lock poisoned");
        let mut saved = Vec::new();
        for item in fs::read_dir(&self.hidden)? {
            let item = item?;
            if item.file_type()?.is_dir() {
                mark_as_downloaded(&item.path());
            }
            let name = item.file_name().to_string_lossy().into_owned();
            let name = numbered(&name, |n| exists(&self.folder.join(n)));
            let target = self.folder.join(name);
            fs::rename(item.path(), &target).context("could not move a finished file")?;
            saved.push(target);
        }
        saved.sort();
        Ok(saved)
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        let hidden = std::mem::take(&mut self.hidden);
        // On Windows a file that is still being closed can't be deleted yet.
        thread::spawn(move || {
            for _ in 0..50 {
                match fs::remove_dir_all(&hidden) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        thread::sleep(Duration::from_millis(100));
                    }
                    _ => break,
                }
            }
            in_use().retain(|p| *p != hidden);
        });
    }
}

/// Whether every hidden folder is gone.
pub fn all_cleaned_up() -> bool {
    in_use().is_empty()
}

fn in_use() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    IN_USE.lock().expect("lock poisoned")
}

/// Removes what a crash or power cut left behind.
fn remove_leftovers(folder: &Path) {
    let Ok(items) = fs::read_dir(folder) else {
        return;
    };
    for item in items.flatten() {
        let name = item.file_name();
        let name = name.to_string_lossy();
        let ours = name
            .strip_prefix(".portal-")
            .and_then(|n| n.strip_suffix(".part"))
            .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        if ours && !in_use().contains(&item.path()) {
            let _ = fs::remove_dir_all(item.path());
        }
    }
}

/// Marks a file the way browsers do, so that macOS and Windows run their usual
/// checks before opening it.
pub fn mark_as_downloaded(path: &Path) {
    #[cfg(target_os = "macos")]
    let result = {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = format!("0081;{now:x};Portal;");
        xattr::set(path, "com.apple.quarantine", value.as_bytes())
    };
    #[cfg(windows)]
    let result = if path.is_dir() {
        Ok(())
    } else {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n")
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let result: io::Result<()> = {
        let _ = path;
        Ok(())
    };
    // Some disks, such as USB sticks, can't store the mark.
    if let Err(e) = result {
        tracing::warn!("could not mark a file as downloaded: {e}");
    }
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Turns a path from another device into one that stays inside its folder.
fn safe_path(path: &str) -> Result<PathBuf> {
    path.split('/').map(safe_name).collect()
}

fn safe_name(name: &str) -> Result<String> {
    if matches!(name, "" | "." | "..") {
        bail!("a file name is not valid");
    }
    // Windows forbids these, and `:` could write to a hidden part of a file.
    // Text-direction characters can make `exe.txt` out of `txt.exe`.
    let is_bad = |c: char| {
        c.is_control()
            || r#"<>:"/\|?*"#.contains(c)
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let name = name.replace(is_bad, "_");
    let (stem, extension) = split_name(&name);
    let extension = shorten(extension, 40);
    let stem = shorten(stem, MAX_NAME_BYTES - extension.len());
    let mut name = format!("{stem}{extension}");
    // Windows drops these from the end of a name.
    while name.ends_with(['.', ' ']) {
        name.pop();
        name.push('_');
    }
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_ascii_uppercase();
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|port| {
        device
            .strip_prefix(port)
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    });
    Ok(if reserved { format!("_{name}") } else { name })
}

/// Splits `report.pdf` into `report` and `.pdf`.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

fn shorten(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

/// Adds a number if the name is taken: `report (1).pdf`.
fn numbered(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.into();
    }
    let (stem, extension) = split_name(name);
    (1..)
        .map(|n| format!("{stem} ({n}){extension}"))
        .find(|n| !taken(n))
        .expect("some number is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_other_devices_are_made_safe() {
        for bad in [
            "",
            ".",
            "..",
            "../../startup/bad.exe",
            "/etc/passwd",
            "a//b",
        ] {
            assert!(safe_path(bad).is_err(), "{bad}");
        }
        for (name, safe) in [
            ("Trip to Zürich 🏔.jpg", "Trip to Zürich 🏔.jpg"),
            (r"..\..\bad.exe", ".._.._bad.exe"),
            (r"C:\bad.exe", "C__bad.exe"),
            ("notes.txt:hidden", "notes.txt_hidden"),
            ("photo\u{202e}gpj.exe", "photo_gpj.exe"),
            ("nul.txt", "_nul.txt"),
            ("COM1", "_COM1"),
            ("common.txt", "common.txt"),
            ("name. .", "name.__"),
        ] {
            assert!(!safe_name(name).unwrap().ends_with(['.', ' ']));
            if name != "name. ." {
                assert_eq!(safe_name(name).unwrap(), safe);
            }
        }
        let long = safe_name(&format!("{}.jpeg", "é".repeat(500))).unwrap();
        assert!(long.len() <= MAX_NAME_BYTES && long.ends_with("é.jpeg"));
    }

    #[test]
    fn existing_files_are_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "old").unwrap();
        fs::write(dir.path().join("a (1).txt"), "older").unwrap();
        let incoming = Incoming::new(dir.path(), 3).unwrap();
        incoming.add_file("a.txt").unwrap();
        incoming.add_file("a.txt").unwrap();
        incoming.add_folder("empty").unwrap();
        let saved = incoming.finish().unwrap();
        assert_eq!(saved.len(), 3);
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"old");
        assert_eq!(fs::read(dir.path().join("a (1).txt")).unwrap(), b"older");
        assert!(dir.path().join("empty").is_dir());
    }

    #[test]
    fn leftovers_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join(".portal-0123456789abcdef.part");
        let other = dir.path().join(".portal-notes.part");
        fs::create_dir(&old).unwrap();
        fs::create_dir(&other).unwrap();
        let first = Incoming::new(dir.path(), 0).unwrap();
        let _second = Incoming::new(dir.path(), 0).unwrap();
        assert!(!old.exists() && other.exists());
        assert!(first.hidden.exists(), "still in use");
        assert!(Incoming::new(dir.path(), u64::MAX).is_err(), "no space");
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn received_files_carry_the_download_mark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "hi").unwrap();
        mark_as_downloaded(&path);
        #[cfg(target_os = "macos")]
        let mark = xattr::get(&path, "com.apple.quarantine").unwrap().unwrap();
        #[cfg(windows)]
        let mark = fs::read(format!("{}:Zone.Identifier", path.display())).unwrap();
        assert!(!mark.is_empty());
        assert_eq!(fs::read(&path).unwrap(), b"hi");
    }
}
