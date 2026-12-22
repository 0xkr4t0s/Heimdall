//! The reference shelf (INV-011, docs/03 §12, ADR-0066): public datasets of FollowTheMoney lines, first
//! the ICIJ Offshore Leaks, kept whole in tables of their own and never loaded into a case.
//!
//! - [`load`]: [`refresh`] brings the datasets up to date (`heimdall datasets refresh reference`, and the
//!   default worker every week).
//! - [`find`]: the people and organisations of a case against the shelf, with what a record is linked to.
//! - [`add`]: one record and its links copied into a case as an import that can be undone.
//! - [`routes`]: `/entities/{entity_id}/reference` and `/cases/{case_id}/reference`.

pub mod add;
pub mod find;
pub mod load;
pub mod routes;

use std::collections::BTreeMap;

pub use add::{Added, add_record};
pub use find::{Dataset, datasets, find_for_case, find_for_entity};
pub use load::{Outcome, Refreshed, refresh};
pub use routes::{ReferenceState, router};

/// A record's values by property, as the dataset has them.
pub type Properties = BTreeMap<String, Vec<String>>;

/// The first of a property's values.
fn first<'a>(properties: &'a Properties, prop: &str) -> Option<&'a str> {
    properties.get(prop)?.first().map(String::as_str)
}

/// A record's page at its publisher, when it is a web address.
fn page(properties: &Properties) -> Option<String> {
    let web = |url: &&String| url.starts_with("https://") || url.starts_with("http://");
    properties.get("sourceUrl")?.iter().find(web).cloned()
}

fn read_properties(value: serde_json::Value) -> crate::Result<Properties> {
    serde_json::from_value(value).map_err(|e| crate::SanctionsError::Data(e.to_string()))
}
