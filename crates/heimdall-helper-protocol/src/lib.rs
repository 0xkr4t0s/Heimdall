//! Layer 0: what Heimdall and the local helper say to each other (NFR-013, ADR-0062, card K1).
//!
//! The helper is a program on the operator's computer (`tools/helper/`, a workspace of its own); the
//! API's side is `heimdall-helper-link`. Both use this crate, so the messages, the pairing and the
//! encryption exist once. Nothing here opens a connection: the crate turns values into the bytes of
//! WebSocket messages and back.
//!
//! - [`code`]: the pairing code the operator carries from Settings to the helper.
//! - [`secure`]: how the two prove who they are, and the encrypted channel that follows.
//! - [`message`]: the messages inside that channel, and typed failures.
//! - [`action`]: the fixed list of things Heimdall may ask for, each with its input, the parts it
//!   streams and its output. Those of the coding container are in [`coding`], those that take its
//!   change out in [`change`], and those of the subscriptions in [`ask`].
//!
//! The order on a connection: the helper opens the WebSocket at [`PATH`] and sends an
//! [`secure::Opening`] as text, then both exchange the handshake's messages, and from then on every
//! WebSocket message is one sealed [`message::ToHelper`] or [`message::FromHelper`].

pub mod action;
pub mod ask;
pub mod change;
pub mod code;
pub mod coding;
pub mod message;
pub mod secure;

pub use action::{Action, Interactive, Status, TestContainer};
pub use code::PairingCode;
pub use message::{Failure, FailureCode, FromHelper, HelperInfo, ToHelper};
pub use secure::{Handshake, Keys, Opening, PublicKey, Purpose, Reader, SecureError, Writer};

/// Changes when the two sides could no longer understand each other. Adding an action doesn't: a
/// helper that doesn't know one answers [`FailureCode::UnknownAction`].
pub const PROTOCOL: u32 = 1;

/// The API's WebSocket for the helper.
pub const PATH: &str = "/api/helper/link";

/// The largest message either side accepts, before encryption.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

/// Why the API closed a connection before it was trusted: the reason text of the WebSocket's close
/// frame. Anyone can send one, so a helper only shows it and never forgets its pairing over it.
pub mod refusal {
    /// The two sides speak different versions of this protocol.
    pub const PROTOCOL: &str = "protocol";
    /// No pairing code is waiting, or it isn't this one, or it has expired or been used.
    pub const CODE: &str = "code";
    /// Heimdall isn't paired with this helper.
    pub const UNKNOWN: &str = "unknown_helper";
    /// The helper couldn't show that it holds the paired key.
    pub const KEY: &str = "key";
    /// Something went wrong on Heimdall's side.
    pub const FAILED: &str = "failed";
}
