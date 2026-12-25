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

impl Workspace {
    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.windows.iter().flat_map(|w| &w.tabs)
    }

    /// Checked on both sides: before sending, and again on arrival, because
    /// what another device sends can't be assumed to be safe to open.
    pub fn check(&self) -> Result<()> {
        ensure!(self.tabs().count() > 0, "there are no tabs to send");
        ensure!(
            self.tabs().count() <= MAX_TABS,
            "Portal can send up to {MAX_TABS} tabs at once"
        );
        ensure!(
            serde_json::to_vec(self)?.len() <= MAX_BYTES,
            "these tabs have too much data to send at once"
        );
        for window in &self.windows {
            ensure!(!window.tabs.is_empty(), "a window has no tabs");
            for tab in &window.tabs {
                // Anything else, such as `file:` or `javascript:`, could do harm.
                ensure!(
                    tab.url.starts_with("https://") || tab.url.starts_with("http://"),
                    "only web pages can be sent"
                );
                ensure!(
                    tab.group.is_none_or(|g| g < window.groups.len()),
                    "a tab is in an unknown group"
                );
            }
            ensure!(
                window
                    .groups
                    .iter()
                    .all(|g| COLORS.contains(&g.color.as_str())),
                "a tab group has an unknown color"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tab(url: &str, group: Option<usize>) -> Workspace {
        Workspace {
            windows: vec![Window {
                tabs: vec![Tab {
                    url: url.into(),
                    group,
                    ..Tab::default()
                }],
                groups: vec![Group {
                    color: "blue".into(),
                    ..Group::default()
                }],
            }],
        }
    }

    #[test]
    fn only_web_pages_pass() {
        assert!(with_tab("https://example.com", Some(0)).check().is_ok());
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            " https://example.com",
            "",
        ] {
            assert!(with_tab(url, None).check().is_err(), "{url}");
        }
    }

    #[test]
    fn broken_workspaces_fail() {
        assert!(Workspace::default().check().is_err());
        assert!(with_tab("https://example.com", Some(1)).check().is_err());

        let mut many = with_tab("https://example.com", None);
        many.windows[0].tabs = vec![many.windows[0].tabs[0].clone(); MAX_TABS + 1];
        assert!(many.check().is_err());

        let long = format!("https://example.com/{}", "a".repeat(MAX_BYTES));
        assert!(with_tab(&long, None).check().is_err());
    }
}
