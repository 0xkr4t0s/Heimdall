//! Layer 3 of the Heimdall backend (docs/02 §5.1, card K1): the API's end of the local helper, the
//! program on the operator's computer that does what no container may (NFR-013, ADR-0062).
//!
//! - [`store`]: the paired helper's row, on the caller's connection.
//! - [`hub`]: [`Hub`], the process's one pairing and one connection, and the calls made over it.
//! - [`socket`]: the WebSocket the helper opens, from the handshake to the end.
//! - [`routes`]: the routes of the "Local helper" section in Settings.
//! - [`desk`]: [`CodeDesk`], the coding session under way and its terminal (AI-016, card K2).
//! - [`changes`]: the review of a session's change and its pull request (card K3).
//! - [`plans`]: signing in to the subscriptions the helper runs (AI-014, card S2).
//! - [`code`]: the routes of the Code panel and the WebSocket of its terminal.
//!
//! The messages, the encryption and the list of actions are `heimdall-helper-protocol`, which the
//! helper itself uses too. Heimdall only ever asks: what a container may use or reach is decided by
//! the helper's own settings, on the other side of the connection.

pub mod changes;
pub mod code;
pub mod desk;
pub mod hub;
pub mod plans;
pub mod routes;
pub mod socket;
pub mod store;

pub use code::{CodeState, code_router, terminal_router};
pub use desk::CodeDesk;
pub use hub::{Call, Caller, Hub, RawCall, Step};
pub use plans::{SignInDesk, plans_router};
pub use routes::{HelperState, openapi, router};
pub use socket::link_router;
