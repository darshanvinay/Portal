//! Finding out whether a newer version of Portal has been released.

use anyhow::Result;
use reqwest::StatusCode;
use serde::Deserialize;

const LATEST: &str = "https://api.github.com/repos/darshanvinay/portal/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// Returns the latest version if it is newer than `current`.
pub async fn newer_than(current: &str) -> Result<Option<String>> {
    let response = crate::mailbox::client()?
        .get(LATEST)
        // GitHub refuses requests without a name.
        .header("user-agent", "Portal")
        .send()
        .await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None); // Nothing has been released yet.
    }
    let body = response.error_for_status()?.bytes().await?;
    let latest = serde_json::from_slice::<Release>(&body)?.tag_name;
    let latest = latest.trim_start_matches('v');
    Ok(is_newer(latest, current).then(|| latest.into()))
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (parse(latest), parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

/// Takes only plain versions such as "1.20.3", so that nothing else from the
/// internet ends up on the screen.
fn parse(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.5.0", "0.5.0"));
        assert!(!is_newer("0.4.9", "0.5.0"));
        assert!(!is_newer("2.0.0-beta", "0.5.0"));
        assert!(!is_newer("<b>9</b>", "0.5.0"));
    }
}
