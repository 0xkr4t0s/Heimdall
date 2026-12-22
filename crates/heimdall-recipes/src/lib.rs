//! Layer 5 of the Heimdall backend (docs/02 §5.1, card W2.4, ADR-0039): server-side recipes
//! (CORE-013, docs/07 §3).
//!
//! A recipe is a named chain of adapter runs. It runs as **one job**: the runs of its first step are
//! made with the job, and each time the job runs dry the worker asks [`Recipes`] (through
//! `heimdall_jobs::recipe::RecipeHook`) for the next step, in the transaction that ends the last
//! run. A step can also ask the operator to choose, open a geolocation investigation, or have
//! nothing to do.
//!
//! - [`recipe`]: what a recipe is ([`Recipe`]), what it reads ([`Seen`]) and what a step can do
//!   ([`Plan`]).
//! - [`domain_pivot`], [`username_sweep`], [`new_video`], [`site_watch`]: the recipes, pure functions of what the
//!   job has found.
//! - [`engine`]: [`Recipes`], which starts them, moves them along and takes the operator's answer.
//! - [`routes`]: `/recipes`, `/cases/{case_id}/recipes`, `/entities/{entity_id}/recipes` and
//!   `/jobs/{job_id}/recipe`.

use heimdall_adapter_sdk::{InputError, LocPart};
use serde_json::{Map, Value};

pub mod domain_pivot;
pub mod engine;
pub mod new_video;
pub mod recipe;
pub mod routes;
pub mod site_watch;
pub mod username_sweep;

pub use engine::{Answer, Recipes, Start};
pub use recipe::{Found, Plan, Recipe, Seen, Want};
pub use routes::{RecipesState, openapi, router};

/// Every recipe, in the order they are listed.
pub static RECIPES: [&dyn Recipe; 4] = [
    &domain_pivot::DomainPivot,
    &new_video::NewVideo,
    &site_watch::SiteWatch,
    &username_sweep::UsernameSweep,
];

/// The recipe of that name.
pub fn recipe(name: &str) -> Option<&'static dyn Recipe> {
    RECIPES.iter().copied().find(|r| r.name() == name)
}

/// What is wrong with an input that is only partly known yet: `taken` are the fields a rule fills in
/// later, from an alert (CORE-016). Each gets a stand-in, and what the recipe says about one that is a
/// guess is left out.
pub fn check_partly(recipe: &dyn Recipe, input: &Map<String, Value>, taken: &[&str]) -> Vec<InputError> {
    let schema = recipe.input_schema();
    let fields = &schema["properties"];
    let mut errors = Vec::new();
    for field in input.keys().map(String::as_str).chain(taken.iter().copied()) {
        if fields.get(field).is_none() {
            errors.push(InputError::at(field, format!("{} has no such field", recipe.title())));
        }
    }
    for field in taken.iter().filter(|field| fields.get(**field).is_some_and(|f| !takes_text(f))) {
        errors.push(InputError::at(field, "this field can't be taken from an alert"));
    }
    for field in recipe.named_by_rules() {
        if input.get(*field).is_none_or(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty)) {
            errors.push(InputError::at(field, "a rule has to name these: nobody is there to choose them"));
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    let mut whole = input.clone();
    let mut guesses = Vec::new();
    for field in taken {
        let stand_in = match *field {
            "url" => "https://example.org/".to_owned(),
            f if f.ends_with("sha256") => "0".repeat(64),
            f => {
                guesses.push(LocPart::from(f));
                "example.org".to_owned()
            }
        };
        whole.insert((*field).to_owned(), Value::String(stand_in));
    }
    if let Err(found) = recipe.check(&whole) {
        errors.extend(found.into_iter().filter(|e| e.loc.first().is_none_or(|at| !guesses.contains(at))));
    }
    errors
}

/// Whether a field of a recipe's form holds text of the operator's own.
fn takes_text(field: &Value) -> bool {
    let text = |f: &Value| f["type"] == "string" && f.get("enum").is_none();
    text(field) || field["anyOf"].as_array().is_some_and(|any| any.iter().any(text))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn wrong(name: &str, input: Value, taken: &[&str]) -> Vec<String> {
        let found = check_partly(recipe(name).unwrap(), input.as_object().unwrap(), taken);
        found.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn core016_a_rules_input_is_checked_before_its_values_are_known() {
        assert_eq!(wrong("domain_pivot", json!({"max_subdomains": 5}), &["domain"]), [""; 0]);
        assert_eq!(wrong("username_sweep", json!({}), &["username"]), [""; 0]);
        assert_eq!(wrong("new_video", json!({"engines": ["revimg_yandex"]}), &["url"]), [""; 0]);
        let place = json!({"bbox": [13.0, 52.0, 13.1, 52.1]});
        assert_eq!(wrong("site_watch", place, &["taken_at"]), [""; 0]);
        assert_eq!(wrong("domain_pivot", json!({}), &[]).len(), 1);
        for (recipe, input, taken, says) in [
            ("domain_pivot", json!({}), "place", "no such field"),
            ("domain_pivot", json!({"domain": "a.example"}), "max_subdomains", "can't be taken"),
            (
                "new_video",
                json!({"url": "https://a.example/", "engines": ["revimg_yandex"]}),
                "frames",
                "can't be taken",
            ),
            ("new_video", json!({"frames": "auto"}), "url", "has to name these"),
            ("new_video", json!({"engines": []}), "url", "has to name these"),
            ("domain_pivot", json!({"max_subdomains": 500}), "domain", "max_subdomains"),
            (
                "new_video",
                json!({"evidence_sha256": "0".repeat(64), "engines": ["revimg_yandex"]}),
                "url",
                "give either",
            ),
        ] {
            let found = wrong(recipe, input, &[taken]);
            assert!(found.len() == 1 && found[0].contains(says), "{says}: {found:?}");
        }
    }
}
