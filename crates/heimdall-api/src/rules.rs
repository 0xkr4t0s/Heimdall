//! What the rules (CORE-016) need of the recipes: `heimdall-monitors` can't see `heimdall-recipes`, which is
//! beside it.

use heimdall_adapter_sdk::LocPart as InputLoc;
use heimdall_http::{FieldError, LocPart};
use serde_json::{Map, Value};

/// Checks what a rule would start a recipe with, before the values from the alert are known.
pub fn check_recipe(name: &str, input: &Map<String, Value>, taken: &[&str]) -> Option<Vec<FieldError>> {
    let recipe = heimdall_recipes::recipe(name)?;
    let errors = heimdall_recipes::check_partly(recipe, input, taken);
    Some(
        errors
            .into_iter()
            .map(|e| FieldError { loc: e.loc.into_iter().map(part).collect(), msg: e.msg })
            .collect(),
    )
}

fn part(at: InputLoc) -> LocPart {
    match at {
        InputLoc::Field(name) => LocPart::from(name),
        InputLoc::Index(i) => LocPart::from(i),
    }
}
