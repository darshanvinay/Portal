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
