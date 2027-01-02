//! Messages between devices: a 4-byte length followed by JSON.

use anyhow::{Context, Result, ensure};
use iroh::{
    EndpointAddr,
    endpoint::{RecvStream, SendStream},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{mailbox::Address, workspace::Workspace};

/// Used once, to introduce two devices.
pub const PAIR_ALPN: &[u8] = b"portal/pair/1";
/// Used to pair with a device on the same network by comparing a code.
pub const NEAR_ALPN: &[u8] = b"portal/near/1";
/// Used between devices that already trust each other.
pub const SYNC_ALPN: &[u8] = b"portal/sync/1";
/// Used for one file transfer between devices that trust each other.
pub const FILE_ALPN: &[u8] = b"portal/file/1";

/// The largest text Portal syncs, in bytes.
pub const MAX_TEXT: usize = 1024 * 1024;
/// JSON can expand one byte of text to six (`\u0000`), plus some overhead.
const MAX_FRAME: usize = 6 * MAX_TEXT + 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct PairRequest {
    pub secret: [u8; 16],
    pub name: String,
    pub addr: EndpointAddr,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum PairResponse {
    Accepted { name: String },
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// Always the first message in each direction.
    Hello {
        name: String,
        addr: EndpointAddr,
    },
    Clipboard {
        text: String,
    },
    Workspace {
        workspace: Workspace,
    },
    /// The sender's open tabs, for use while it is off. `None` means that it no
    /// longer shares them.
    OpenTabs {
        workspace: Option<Workspace>,
        /// Seconds since the tabs last changed.
        age: u64,
        /// Goes up with every change. In milliseconds since 1970, by the
        /// sender's clock.
        #[serde(default)]
        version: u64,
    },
    /// Where the sender keeps an online copy of its open tabs.
    Mailbox {
        address: Address,
    },
    /// A message from a newer version of Portal. It is ignored.
    #[serde(other)]
    Unknown,
}

pub async fn write_frame<T: Serialize>(stream: &mut SendStream, value: &T) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    ensure!(body.len() <= MAX_FRAME, "message is too large");
    stream.write_all(&(body.len() as u32).to_be_bytes()).await?;
    stream.write_all(&body).await?;
    Ok(())
}

pub async fn read_frame<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<T> {
    let mut len = [0; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    // Checked before allocating, so a peer can't make Portal run out of memory.
    ensure!(len <= MAX_FRAME, "message is too large");
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await?;
    serde_json::from_slice(&body).context("message is not valid")
}

/// Device names come from other devices, so tidy them before display.
pub fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_.()'’".contains(*c))
        .take(40)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Unnamed device".into()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_messages_are_ignored() {
        let m: Message = serde_json::from_str(r#"{"type":"hologram","size":3}"#).unwrap();
        assert_eq!(m, Message::Unknown);
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(
            clean_name("Darshan’s MacBook\n\u{202e}"),
            "Darshan’s MacBook"
        );
        assert_eq!(clean_name("\u{0}"), "Unnamed device");
    }
}
