//! A browser workspace: windows, tabs and tab groups.
//!
//! The Chrome extension builds and opens these, so the field names here must
//! match `apps/chrome-extension/worker.js`.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const MAX_TABS: usize = 500;
/// Chrome refuses messages from apps that are larger than 1 MB.
const MAX_BYTES: usize = 900 * 1024;
const MAX_SHARED_URL: usize = 8 * 1024;
const COLORS: &[&str] = &[
    "grey", "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub windows: Vec<Window>,
    /// Single tabs, which open in the current window instead of a new one.
    #[serde(default)]
    pub loose: bool,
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

impl Window {
    /// The names of the groups that have one.
    pub fn group_names(&self) -> Vec<String> {
        let names = self.groups.iter().map(|g| g.title.clone());
        names.filter(|name| !name.is_empty()).collect()
    }
}

impl Workspace {
    /// Picks out one window, or one tab of it. A single tab opens on its own,
    /// without its group.
    pub fn part(mut self, window: usize, tab: Option<usize>) -> Option<Self> {
        if window >= self.windows.len() {
            return None;
        }
        let mut picked = self.windows.swap_remove(window);
        if let Some(tab) = tab {
            let tab = Tab {
                pinned: false,
                group: None,
                ..picked.tabs.get(tab)?.clone()
            };
            picked = Window {
                tabs: vec![tab],
                groups: vec![],
            };
        }
        Some(Self {
            windows: vec![picked],
            loose: tab.is_some(),
        })
    }

    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.windows.iter().flat_map(|w| &w.tabs)
    }

    /// Shortens a list of open tabs until it can be shared. Nobody chose these
    /// tabs one by one, so leaving some out is better than an error.
    pub fn shortened(mut self) -> Option<Self> {
        let mut limit = MAX_TABS;
        loop {
            let mut left = limit;
            for window in &mut self.windows {
                window
                    .tabs
                    .retain(|t| t.url.len() <= MAX_SHARED_URL && t.title.len() <= MAX_SHARED_URL);
                window.tabs.truncate(left);
                left -= window.tabs.len();
            }
            self.windows.retain(|w| !w.tabs.is_empty());
            if self.check().is_ok() {
                return Some(self);
            }
            limit /= 2;
            if limit == 0 {
                return None;
            }
        }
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
            loose: false,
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

    #[test]
    fn one_window_or_tab_can_be_picked() {
        let mut two = with_tab("https://a.example", Some(0));
        two.windows
            .extend(with_tab("https://b.example", Some(0)).windows);
        let window = two.clone().part(1, None).unwrap();
        assert_eq!(window, with_tab("https://b.example", Some(0)));
        let tab = two.clone().part(0, Some(0)).unwrap();
        assert!(tab.loose && tab.check().is_ok());
        assert_eq!(tab.windows[0].tabs[0].group, None);
        assert_eq!(two.clone().part(2, None), None);
        assert_eq!(two.part(0, Some(1)), None);
    }

    #[test]
    fn long_lists_are_shortened_to_share() {
        let url = format!("https://example.com/{}", "a".repeat(4000));
        let mut many = with_tab(&url, None);
        many.windows[0].tabs = vec![many.windows[0].tabs[0].clone(); 2000];
        let short = many.shortened().unwrap();
        assert!(short.check().is_ok());
        assert!(short.tabs().count() > 100);
        assert_eq!(Workspace::default().shortened(), None);
    }
}
