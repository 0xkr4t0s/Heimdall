//! `inv_phone` (INV-009, card W2.9): what a phone number says about itself, from libphonenumber's
//! numbering plans (`heimdall_ftm::phone`): its country, the type of line, whether the plan has such
//! numbers, and the ways it is written, to search for.
//!
//! Computed locally: nothing leaves the machine, nothing is captured and nothing is emitted to the
//! graph, which holds the number already where the run is a pivot from it.

pub mod describe;
pub mod input;

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result};

pub use describe::{PhoneNumber, Variant, describe};
pub use input::PhoneInput;

pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_phone's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvPhone {
    InvPhone
}

#[derive(Debug, Clone, Copy, Default)]
pub struct InvPhone;

/// `+442079460018: United Kingdom, fixed line`.
pub fn message(result: &PhoneNumber) -> String {
    let place = match (&result.country_name, result.possible_countries.is_empty()) {
        (Some(name), _) => name.clone(),
        (None, true) => "no country".to_owned(),
        (None, false) => format!("country unclear (+{})", result.calling_code),
    };
    let kind = match (result.line_type, result.problem) {
        (Some(kind), _) => kind.replace('_', " "),
        (None, problem) => format!("not valid: {}", problem.unwrap_or("unknown type")),
    };
    format!("{}: {place}, {kind}", result.e164)
}

#[async_trait]
impl Adapter for InvPhone {
    type Input = PhoneInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: PhoneInput) -> Result<RunSummary, AdapterError> {
        let result = describe(&input);
        emit_result(ctx, &result).await?;
        Ok(RunSummary { message: message(&result), results: 1, evidence: 0, tool_version: None })
    }
}
