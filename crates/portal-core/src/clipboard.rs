//! Clipboard sync: which changes to send, which to ignore, and system access.

use std::{sync::Mutex, thread, time::Duration};

use anyhow::{Result, anyhow};
use clipboard_rs::{
    Clipboard, ClipboardContent, ClipboardContext, ClipboardHandler, ClipboardWatcher,
    ClipboardWatcherContext, ContentFormat,
};

use crate::{protocol::MAX_TEXT, ticket};

/// Prevents echo loops: text received from another device must not be sent back.
#[derive(Default)]
pub struct EchoFilter(Mutex<State>);

#[derive(Default)]
struct State {
    /// The text both sides already have.
    current: Option<String>,
    /// Text Portal just wrote, whose change notification is still to come.
    expected_echo: Option<String>,
}

impl EchoFilter {
    /// The user copied something. Returns whether to send it.
    pub fn copied_here(&self, text: &str) -> bool {
        let mut s = self.0.lock().expect("lock poisoned");
        if s.expected_echo.take().as_deref() == Some(text) {
            return false;
        }
        s.current = Some(text.into());
        true
    }

    /// Text arrived from another device. Returns whether to write it.
    pub fn arrived(&self, text: &str) -> bool {
        let mut s = self.0.lock().expect("lock poisoned");
        if s.current.as_deref() == Some(text) {
            return false;
        }
        s.current = Some(text.into());
        s.expected_echo = Some(text.into());
        true
    }
}

/// Formats that apps add to say "this is a secret" or "this is temporary".
/// macOS: <https://nspasteboard.org>. Windows: "Clipboard Formats" on Microsoft Learn.
const PRIVATE_FORMATS: &[&str] = &[
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
    "com.agilebits.onepassword",
    "de.petermaurer.TransientPasteboardType",
    "com.typeit4me.clipping",
    "Pasteboard generator type",
    "ExcludeClipboardContentFromMonitorProcessing",
    "Clipboard Viewer Ignore",
    "x-kde-passwordManagerHint",
];

/// Windows formats that mean "private" when their value is zero.
const PRIVATE_IF_ZERO: &[&str] = &["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"];

fn is_private(clipboard: &ClipboardContext) -> bool {
    let has = |format: &str| clipboard.has(ContentFormat::Other(format.into()));
    if PRIVATE_FORMATS.iter().any(|f| has(f)) {
        return true;
    }
    PRIVATE_IF_ZERO.iter().any(|f| {
        // If the value can't be read, assume the text is private.
        has(f)
            && clipboard
                .get_buffer(f)
                .map_or(true, |v| v.iter().all(|byte| *byte == 0))
    })
}

/// Reads the clipboard's text, unless it is private, empty or too long.
fn read_shareable(clipboard: &ClipboardContext) -> Option<String> {
    if !clipboard.has(ContentFormat::Text) || is_private(clipboard) {
        return None;
    }
    let text = clipboard.get_text().ok()?;
    // Checked again in case a secret was copied between the check and the read.
    // A pairing link is a secret too, so it must not go to other devices.
    if text.is_empty()
        || text.len() > MAX_TEXT
        || text.trim_start().starts_with(ticket::PREFIX)
        || is_private(clipboard)
    {
        return None;
    }
    Some(text)
}

struct Handler<F> {
    clipboard: ClipboardContext,
    on_text: F,
}

impl<F: FnMut(String) + Send> ClipboardHandler for Handler<F> {
    fn on_clipboard_change(&mut self) {
        if let Some(text) = read_shareable(&self.clipboard) {
            (self.on_text)(text);
        }
    }
}

/// Calls `on_text` whenever the user copies text that may be shared.
pub fn watch(on_text: impl FnMut(String) + Send + 'static) -> Result<()> {
    // Fail now, rather than inside the thread, if there is no clipboard.
    open()?;
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            let run = || -> Result<()> {
                let clipboard = open()?;
                let mut watcher =
                    ClipboardWatcherContext::new().map_err(|e| anyhow!("clipboard: {e}"))?;
                watcher.add_handler(Handler { clipboard, on_text });
                watcher.start_watch();
                Ok(())
            };
            if let Err(e) = run() {
                tracing::error!("clipboard watching stopped: {e:#}");
            }
        })?;
    Ok(())
}

/// The clipboard's text, unless it is private or can't be read.
pub fn current_text() -> Option<String> {
    read_shareable(&open().ok()?)
}

/// Puts text from another device on the clipboard.
pub fn write(text: &str) -> Result<()> {
    // Another app may hold the clipboard for a moment, so check and retry.
    for _ in 0..5 {
        let clipboard = open()?;
        if clipboard.set(contents(text)).is_ok()
            && clipboard.get_text().is_ok_and(|now| now == text)
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(anyhow!("another app is using the clipboard"))
}

fn contents(text: &str) -> Vec<ClipboardContent> {
    let mut contents = vec![ClipboardContent::Text(text.into())];
    if cfg!(windows) {
        // Keep Windows from uploading it to Microsoft's own clipboard sync.
        contents.push(ClipboardContent::Other(
            "CanUploadToCloudClipboard".into(),
            0u32.to_le_bytes().to_vec(),
        ));
    }
    contents
}

fn open() -> Result<ClipboardContext> {
    ClipboardContext::new().map_err(|e| anyhow!("the clipboard is unavailable: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn received_text_is_not_sent_back() {
        let filter = EchoFilter::default();
        assert!(filter.arrived("hi"));
        assert!(!filter.copied_here("hi"), "this is our own write");
        assert!(filter.copied_here("hi"), "the user copied it again");
        assert!(!filter.arrived("hi"), "already on the clipboard");
    }

    #[test]
    fn a_missed_echo_does_not_hide_a_later_copy() {
        let filter = EchoFilter::default();
        assert!(filter.arrived("one"));
        assert!(filter.copied_here("two"));
        assert!(filter.copied_here("one"));
    }

    /// Uses this computer's real clipboard, and replaces what is on it.
    /// Run with `cargo test -p portal-core -- --include-ignored`.
    #[test]
    #[ignore = "replaces what is on the clipboard"]
    fn private_text_is_never_read() {
        let clipboard = open().unwrap();
        let copy = |text: &str, marker: Option<(&str, u32)>| {
            let mut contents = vec![ClipboardContent::Text(text.into())];
            if let Some((format, value)) = marker {
                let value = value.to_le_bytes().to_vec();
                contents.push(ClipboardContent::Other(format.into(), value));
            }
            clipboard.set(contents).unwrap();
            thread::sleep(Duration::from_millis(100));
            assert_eq!(clipboard.get_text().unwrap(), text);
            read_shareable(&clipboard)
        };

        assert_eq!(copy("hello", None).as_deref(), Some("hello"));
        // This way of writing accepts only names like `org.example.name` on
        // macOS, which leaves out the Windows names and one old Mac one.
        let writable = |format: &&&str| !cfg!(target_os = "macos") || format.contains('.');
        for format in PRIVATE_FORMATS.iter().filter(writable) {
            assert_eq!(copy("password", Some((format, 1))), None, "{format}");
        }
        for format in PRIVATE_IF_ZERO.iter().filter(writable) {
            assert_eq!(copy("password", Some((format, 0))), None, "{format}");
            assert!(copy("fine", Some((format, 1))).is_some(), "{format}");
        }
        let link = format!("{}abc", ticket::PREFIX);
        assert_eq!(copy(&link, None), None);

        write("from another device").unwrap();
        assert_eq!(clipboard.get_text().unwrap(), "from another device");
    }
}
