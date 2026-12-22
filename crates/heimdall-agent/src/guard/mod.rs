//! What stands between text from outside and the case (AI-013, ADR-0050, 06 §10).
//!
//! A page, a sign in a picture or a line of metadata can hold instructions for the agent. The agent is
//! asked not to follow them, and nothing here relies on that:
//!
//! - **In:** in a session, text from outside reaches the model only as quotes picked by a separate call
//!   without tools ([`crate::session::reader`]).
//! - **Out:** the input of every call that leaves the machine is compared with what is private in the
//!   case ([`private`], [`case`]). A call that would send some of it is held until the operator releases
//!   it. This holds for rounds and sessions alike, because both go through the runtime's `dispatch`.
//! - **Rights:** the approval for outside tools, a release, the budget and the list of tools that run
//!   without asking are changed only by the operator's routes and the settings. No tool reaches them.

pub mod case;
pub mod private;
pub mod text;

use heimdall_adapter_sdk::AdapterMeta;
use heimdall_adapter_sdk::meta::AdapterKind;

/// Whether a call of this adapter sends its input out of the machine: all but the tools that work on the
/// case's own files or only compute.
pub fn leaves(meta: &AdapterMeta) -> bool {
    !(meta.kind == AdapterKind::Tool && meta.egress.default_route == "direct")
}
