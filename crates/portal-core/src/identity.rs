//! This device's identity: one private key, created on first launch.

use anyhow::{Context, Result, anyhow};
use iroh::SecretKey;

const SERVICE: &str = "app.portal.desktop";

/// Loads the key from the system's secure storage (Keychain on macOS,
/// Credential Manager on Windows), creating it on first launch.
///
/// `profile` separates several copies of Portal on one computer.
pub fn load_or_create(profile: &str) -> Result<SecretKey> {
    let entry = keyring::Entry::new(SERVICE, &format!("device-key:{profile}"))
        .context("secure storage is unavailable")?;
    match entry.get_secret() {
        Ok(bytes) => {
            let bytes: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow!("the stored device key is damaged"))?;
            Ok(SecretKey::from_bytes(&bytes))
        }
        // Only a missing key may be replaced. After any other error (such as a
        // denied Keychain prompt) a new key would silently break every pairing.
        Err(keyring::Error::NoEntry) => {
            let key = SecretKey::generate();
            entry
                .set_secret(&key.to_bytes())
                .context("could not save the device key")?;
            Ok(key)
        }
        Err(e) => Err(e).context("could not read the device key"),
    }
}
