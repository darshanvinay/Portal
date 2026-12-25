//! The part of Portal that has no user interface.
//!
//! - [`identity`]: this device's private key.
//! - [`trust`]: the devices this one has agreed to talk to.
//! - [`ticket`]: the pairing link shown to the user.
//! - [`protocol`]: the messages devices send each other.
//! - [`clipboard`]: noticing and applying clipboard changes.

pub mod clipboard;
pub mod identity;
pub mod protocol;
pub mod ticket;
pub mod trust;
