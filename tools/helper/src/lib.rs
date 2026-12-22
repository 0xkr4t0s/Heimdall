//! heimdall-helper (card K1, NFR-013, ADR-0062): the program on the operator's computer that does a
//! fixed list of things for Heimdall. Heimdall runs in containers and must not hold the keys to Docker
//! or to the computer; this program holds them, and does nothing it isn't built to do.
//!
//! It dials out to the Heimdall on the same computer and listens on no port. What the two say to each
//! other, and how they prove who they are, is in `heimdall-helper-protocol`.
//!
//! - [`settings`]: the helper's own settings, which Heimdall can't change.
//! - [`state`]: the pairing and the private key.
//! - [`link`]: pairing, the connection, and disconnecting.
//! - [`actions`]: the list of things it does.
//! - [`coding`]: those of the coding container (AI-016).
//! - [`ask`]: those of the subscriptions (AI-014).
//! - [`sandbox`]: how a container is started, with [`docker`] and [`images`] below it.
//! - [`volumes`]: what the containers leave on disk.

pub mod actions;
pub mod ask;
pub mod coding;
pub mod docker;
pub mod images;
pub mod link;
pub mod sandbox;
pub mod settings;
pub mod state;
pub mod volumes;
