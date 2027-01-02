//! The pairing code: eight characters to type instead of a long link.
//!
//! The link itself waits in a mailbox whose keys are made from the code. The
//! server sees only the mailbox's address, so it can't read the link or swap it
//! for another one. Trying out codes is the only way in: there are 2^40 of
//! them, each takes a lot of work, and a link works once, for ten minutes. The
//! user who shows the code still has to approve the other device by name.

use anyhow::{Context, Result, anyhow, ensure};
use argon2::{Algorithm, Argon2, Params, Version};

use crate::mailbox::Owner;

/// Leaves out I, L, O and U, which are easy to confuse with others.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 8;
/// Changing this or the numbers in [`owner`] makes old and new versions of
/// Portal unable to use each other's codes.
const SALT: &[u8] = b"portal 2027-01-02 pairing code";
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;

/// Makes a code such as "K7QM-4XZP".
pub fn generate() -> Result<String> {
    let mut random = [0; LENGTH];
    getrandom::fill(&mut random).map_err(|e| anyhow!("no secure random numbers: {e}"))?;
    let code = random.map(|byte| char::from(ALPHABET[usize::from(byte % 32)]));
    let (a, b) = code.split_at(LENGTH / 2);
    Ok(format!("{}-{}", String::from_iter(a), String::from_iter(b)))
}

/// Returns the mailbox that belongs to a code, however the user typed it. This
/// is slow on purpose.
pub fn owner(typed: &str) -> Result<Owner> {
    let code =
        normalize(typed).context("that is not a Portal code. It has 8 letters and digits")?;
    let params = Params::new(MEMORY_KIB, PASSES, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(&code, SALT, &mut key)
        .map_err(|e| anyhow!("could not use the code: {e}"))?;
    Ok(Owner::from_bytes(&key))
}

fn normalize(typed: &str) -> Result<Vec<u8>> {
    let mut code = Vec::new();
    for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let c = u8::try_from(c)?;
        ensure!(ALPHABET.contains(&c), "unknown character");
        code.push(c);
    }
    ensure!(code.len() == LENGTH, "wrong length");
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_can_be_typed_carelessly() {
        let code = generate().unwrap();
        assert_eq!(code.len(), LENGTH + 1);
        assert_eq!(normalize(&code).unwrap().len(), LENGTH);
        assert_eq!(normalize(" k7om 4xlp ").unwrap(), b"K70M4X1P");
        for wrong in [
            "",
            "K7QM-4XZ",
            "K7QM-4XZPP",
            "K7QM-4XZ!",
            "K7QM-4XZU",
            "K7QM-4XZé",
        ] {
            assert!(normalize(wrong).is_err(), "{wrong}");
        }
    }

    /// Fails if a change would stop versions of Portal from pairing by code.
    #[test]
    fn a_code_always_leads_to_the_same_mailbox() {
        let key = owner("K7QM-4XZP").unwrap().to_bytes();
        assert_eq!(key, owner("k7qm4xzp").unwrap().to_bytes());
        assert_ne!(key, owner("K7QM-4XZQ").unwrap().to_bytes());
        assert_eq!(key[..4], [118, 31, 18, 133]);
    }
}
