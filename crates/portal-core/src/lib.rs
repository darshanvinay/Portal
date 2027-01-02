//! The part of Portal that has no user interface.
//!
//! - [`identity`]: this device's private key.
//! - [`trust`]: the devices this one has agreed to talk to.
//! - [`ticket`]: the pairing link shown to the user.
//! - [`code`]: a short code to type instead of the link.
//! - [`protocol`]: the messages devices send each other.
//! - [`node`]: connections, pairing and online status.
//! - [`workspace`]: Chrome windows, tabs and groups.
//! - [`files`]: reading files to send, and saving received ones.
//! - [`mailbox`]: an encrypted online copy of the open tabs.
//! - [`clipboard`]: noticing and applying clipboard changes.
//! - [`updates`]: whether a newer version of Portal is out.

pub mod clipboard;
pub mod code;
pub mod files;
pub mod identity;
pub mod mailbox;
pub mod node;
pub mod protocol;
pub mod ticket;
pub mod trust;
pub mod updates;
pub mod workspace;
