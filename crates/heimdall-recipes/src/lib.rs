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
//! - [`domain_pivot`], [`username_sweep`], [`new_video`]: the recipes, pure functions of what the
//!   job has found.
//! - [`engine`]: [`Recipes`], which starts them, moves them along and takes the operator's answer.
//! - [`routes`]: `/recipes`, `/cases/{case_id}/recipes`, `/entities/{entity_id}/recipes` and
//!   `/jobs/{job_id}/recipe`.

pub mod domain_pivot;
pub mod engine;
pub mod new_video;
pub mod recipe;
pub mod routes;
pub mod username_sweep;

pub use engine::{Answer, Recipes, Start};
pub use recipe::{Found, Plan, Recipe, Seen, Want};
pub use routes::{RecipesState, openapi, router};

/// Every recipe, in the order they are listed.
pub static RECIPES: [&dyn Recipe; 3] =
    [&domain_pivot::DomainPivot, &new_video::NewVideo, &username_sweep::UsernameSweep];

/// The recipe of that name.
pub fn recipe(name: &str) -> Option<&'static dyn Recipe> {
    RECIPES.iter().copied().find(|r| r.name() == name)
}
