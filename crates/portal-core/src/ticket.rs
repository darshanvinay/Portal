//! The pairing link: `portal://pair/<data>`.
//!
//! It carries the inviting device's public key, so the other device knows
//! exactly whom to connect to, and a one-time secret that proves the other
//! device was given the link.

use anyhow::{Context, Result, ensure};
use data_encoding::BASE64URL_NOPAD;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};

pub const PREFIX: &str = "portal://pair/";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingTicket {
    pub addr: EndpointAddr,
    pub secret: [u8; 16],
}

impl PairingTicket {
    pub fn to_link(&self) -> String {
        let json = serde_json::to_vec(self).expect("a ticket always serializes");
        format!("{PREFIX}{}", BASE64URL_NOPAD.encode(&json))
    }

    pub fn from_link(link: &str) -> Result<Self> {
        // Chat apps may wrap a long link over several lines.
        let link: String = link.split_whitespace().collect();
        let data = link
            .strip_prefix(PREFIX)
            .context("this is not a Portal pairing link")?;
        ensure!(data.len() < 8192, "this pairing link is too long");
        let json = BASE64URL_NOPAD
            .decode(data.as_bytes())
            .context("this pairing link is incomplete")?;
        serde_json::from_slice(&json).context("this pairing link is damaged")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_round_trips_and_rejects_damage() {
        let ticket = PairingTicket {
            addr: EndpointAddr::new(iroh::SecretKey::generate().public())
                .with_ip_addr("192.168.1.5:4000".parse().unwrap()),
            secret: [7; 16],
        };
        let link = ticket.to_link();
        assert!(PairingTicket::from_link(&link).unwrap() == ticket);

        let (a, b) = link.split_at(40);
        assert!(PairingTicket::from_link(&format!(" {a}\n{b} ")).unwrap() == ticket);

        assert!(PairingTicket::from_link("https://example.com").is_err());
        assert!(PairingTicket::from_link(&link[..link.len() - 5]).is_err());
    }
}
