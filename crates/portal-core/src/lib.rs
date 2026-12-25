//! The part of Portal that has no user interface.
//!
//! - [`identity`]: this device's private key.
//! - [`trust`]: the devices this one has agreed to talk to.
//! - [`ticket`]: the pairing link shown to the user.

pub mod identity;
pub mod ticket;
pub mod trust;
