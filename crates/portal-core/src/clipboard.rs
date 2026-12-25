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
}
