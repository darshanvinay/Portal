//! A browser workspace: windows, tabs and tab groups.
//!
//! The Chrome extension builds and opens these, so the field names here must
//! match `apps/chrome-extension/worker.js`.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const MAX_TABS: usize = 500;
/// Chrome refuses messages from apps that are larger than 1 MB.
const MAX_BYTES: usize = 900 * 1024;
const COLORS: &[&str] = &[
    "grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub windows: Vec<Window>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub tabs: Vec<Tab>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub url: String,
    pub title: String,
    #[serde(default)]
    pub pinned: bool,
    /// The tab's group, as a position in [`Window::groups`].
    #[serde(default)]
    pub group: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub title: String,
    pub color: String,
    #[serde(default)]
    pub collapsed: bool,
}
