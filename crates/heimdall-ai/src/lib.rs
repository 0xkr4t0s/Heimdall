//! Layer 2 of the Heimdall backend (docs/02 §5.1): the AI layer, ported from `heimdall/ai/` and the
//! AI settings routes of the Python reference (card R10).
//!
//! - [`provider`]: the [`LlmProvider`] trait every AI task uses (ADR-0010), with the Claude API
//!   ([`claude`]) and Ollama ([`ollama`]) behind it. All traffic goes through heimdall-egress, and
//!   the Claude provider fails closed when its route is down.
//! - [`conversation`]: a conversation with tools (AI-012), whose history only grows; [`turn`] asks for
//!   the model's next turn within the spend caps, and [`reply`] says how it ended.
//! - [`prompts`]: versioned prompt templates (`<name>.v<N>.md`), shipped in `prompts/`.
//! - [`guard`]: no configured secret reaches a prompt (NFR-008).
//! - [`policy`]: the per-case LLM policy, applied strictly (AI-006), and the providers a deployment
//!   has configured, with the Anthropic key entered in Settings ([`keys`], ADR-0028).
//! - [`limits`] and [`ledger`]: the AI spend ledger and its caps (AI-011).
//! - [`schema`]: the JSON schema the Claude API's structured output accepts.
//! - [`routes`]: `GET /api/ai/status`, the Anthropic key, spend limits and usage.
//! - [`testing`]: a scripted provider for tests.
//!
//! Differences from the Python code are listed in the crate's README.

pub mod claude;
mod claude_models;
pub mod conversation;
pub mod guard;
pub mod keys;
pub mod ledger;
pub mod limits;
pub mod ojson;
pub mod ollama;
pub mod plans;
pub mod policy;
pub mod prompts;
pub mod provider;
pub mod pydantic;
pub mod pystr;
mod pyurl;
pub mod reply;
pub mod routes;
pub mod schema;
pub mod testing;
pub mod turn;
pub mod types;

pub use provider::{LlmProvider, OutputSchema, structured};
pub use types::{AiError, AiErrorClass, Completion, Provenance, ProviderName, Structured, Usage};
