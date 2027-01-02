//! An encrypted online copy of a device's open tabs, for when it is off.
//!
//! Each device writes to a mailbox of its own. The mailbox's address is a public
//! key: the server accepts only messages signed by the matching private key.
//! Paired devices get the address and a separate key that can only read.
//! `apps/mailbox` is the server, which sees neither key.

use std::{
    io::{Read, Write},
    sync::Once,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use iroh::{PublicKey, SecretKey, Signature};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Signed along with every message, so that the signature fits nothing else.
const CONTEXT: &[u8] = b"portal/mailbox/1";
/// A message is a signature, a time, a nonce and the encrypted text.
const SIGNATURE: usize = Signature::LENGTH;
const TIME: usize = 8;
const NONCE: usize = 24;
/// The server's limit.
const MAX_MESSAGE: usize = 1_000_000;
/// After decompression, so that a small message can't fill the memory.
const MAX_TEXT: u64 = 2 * 1024 * 1024;

/// The private key of a mailbox. It stays on the device that writes to it.
pub struct Owner(SecretKey);

/// What a paired device needs to read a mailbox.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    id: PublicKey,
    key: [u8; 32],
}

// Keeps the key out of logs.
impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Address({})", self.id.fmt_short())
    }
}

impl Owner {
    pub fn generate() -> Self {
        Self(SecretKey::generate())
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        Self(SecretKey::from_bytes(bytes))
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn address(&self) -> Address {
        Address {
            id: self.0.public(),
            key: blake3::derive_key("portal 2026-12-31 mailbox reading key", &self.0.to_bytes()),
        }
    }

    fn seal(&self, time: u64, value: &impl Serialize) -> Result<Vec<u8>> {
        let mut text = DeflateEncoder::new(Vec::new(), Compression::default());
        text.write_all(&serde_json::to_vec(value)?)?;
        let text = text.finish()?;

        let mut nonce = [0; NONCE];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("no secure random numbers: {e}"))?;
        let address = self.address();
        let encrypted = address
            .cipher()
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &text,
                    aad: &time.to_be_bytes(),
                },
            )
            .map_err(|_| anyhow!("could not encrypt"))?;
        let mut signed = CONTEXT.to_vec();
        signed.extend(time.to_be_bytes());
        signed.extend(nonce);
        signed.extend(encrypted);
        let mut message = self.0.sign(&signed).to_bytes().to_vec();
        message.extend(&signed[CONTEXT.len()..]);
        ensure!(
            message.len() <= MAX_MESSAGE,
            "too many tabs to store online"
        );
        Ok(message)
    }
}

impl Address {
    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&self.key.into())
    }

    /// Returns the message's time and contents, if its owner wrote it.
    fn open<T: DeserializeOwned>(&self, message: &[u8]) -> Result<(u64, T)> {
        let (signature, rest) = message
            .split_first_chunk::<SIGNATURE>()
            .context("the message is too short")?;
        let signed = [CONTEXT, rest].concat();
        self.id
            .verify(&signed, &Signature::from_bytes(signature))
            .map_err(|_| anyhow!("the message has a wrong signature"))?;
        let (time, rest) = rest
            .split_first_chunk::<TIME>()
            .context("the message is too short")?;
        let (nonce, encrypted) = rest
            .split_first_chunk::<NONCE>()
            .context("the message is too short")?;
        let text = self
            .cipher()
            .decrypt(
                &XNonce::from(*nonce),
                Payload {
                    msg: encrypted,
                    aad: time,
                },
            )
            .map_err(|_| anyhow!("could not decrypt the message"))?;
        let mut json = Vec::new();
        DeflateDecoder::new(text.as_slice())
            .take(MAX_TEXT)
            .read_to_end(&mut json)?;
        Ok((u64::from_be_bytes(*time), serde_json::from_slice(&json)?))
    }
}

/// The connection to the server.
#[derive(Clone)]
pub struct Server {
    client: Client,
    url: Url,
}

pub(crate) fn client() -> Result<Client> {
    static TLS: Once = Once::new();
    // Fails if there is a default already, which is just as good.
    TLS.call_once(|| _ = (*iroh::tls::default_provider()).clone().install_default());
    Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .context("could not prepare secure connections")
}

#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    Yes,
    /// The mailbox holds a message with this later time.
    TooOld(u64),
}

impl Server {
    pub fn new(url: &str) -> Result<Self> {
        Ok(Self {
            client: client()?,
            url: Url::parse(url)?.join("/v1/")?,
        })
    }

    pub async fn write(&self, owner: &Owner, time: u64, value: &impl Serialize) -> Result<Written> {
        let response = self
            .client
            .put(self.url.join(&owner.address().id.to_string())?)
            .body(owner.seal(time, value)?)
            .send()
            .await?;
        if response.status() == StatusCode::CONFLICT {
            let newest = response.text().await?.parse();
            return Ok(Written::TooOld(newest.context("unexpected answer")?));
        }
        response.error_for_status()?;
        Ok(Written::Yes)
    }

    /// Returns nothing if there is no message that is newer than `after`.
    pub async fn read<T: DeserializeOwned>(
        &self,
        address: &Address,
        after: u64,
    ) -> Result<Option<(u64, T)>> {
        let mut url = self.url.join(&address.id.to_string())?;
        url.set_query(Some(&format!("after={after}")));
        let mut response = self.client.get(url).send().await?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::NO_CONTENT
        ) {
            return Ok(None);
        }
        response = response.error_for_status()?;
        let mut message = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            message.extend(chunk);
            ensure!(message.len() <= MAX_MESSAGE, "the answer is too large");
        }
        // The server can't be trusted to leave out what was read before.
        Ok(Some(address.open(&message)?).filter(|(time, _)| *time > after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_owner_can_write_and_only_readers_can_read() {
        let owner = Owner::generate();
        let message = owner.seal(7, &"https://secret.example").unwrap();
        let text = String::from_utf8_lossy(&message);
        assert!(!text.contains("secret"));

        let read = |address: Address, message: &[u8]| address.open::<String>(message);
        let (time, value) = read(owner.address(), &message).unwrap();
        assert_eq!((time, value.as_str()), (7, "https://secret.example"));

        for i in [0, SIGNATURE, SIGNATURE + TIME, message.len() - 1] {
            let mut changed = message.clone();
            changed[i] ^= 1;
            assert!(read(owner.address(), &changed).is_err(), "byte {i}");
        }
        assert!(read(owner.address(), &message[..80]).is_err());
        assert!(read(Owner::generate().address(), &message).is_err());
        let mut wrong_key = owner.address();
        wrong_key.key[0] ^= 1;
        assert!(read(wrong_key, &message).is_err());
    }

    #[test]
    fn an_owner_can_be_stored() {
        let owner = Owner::generate();
        let same = Owner::from_bytes(&owner.to_bytes());
        assert_eq!(owner.address(), same.address());
    }
}
