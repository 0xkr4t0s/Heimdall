//! The part of FollowTheMoney that Heimdall uses, in Rust (card R3, ADR-0043): the schema model
//! loaded from FtM's own YAML plus the `Hd*` extension, property cleaning for FtM's value types,
//! the 03 §3 normalisation rules, entity ids and fingerprints, and captions. It replaces the
//! `followthemoney` library and `heimdall.graph.{model,props,normalize,identity}`.
//!
//! Nothing here does I/O. The schema files (`schema/`) and the tables the Python libraries carry
//! (`data/`: country names, phone number plans, the public suffix list, Unicode tables at
//! Python's version) are written by `scripts/rust_parity/ftm_data.py` (the phone number plans by
//! `scripts/phone_data.py`) from the versions in `data/versions.json` and compiled in. `tests/parity.rs` holds the crate to what the Python code
//! answers; the README lists the few places where it knowingly answers differently.
//!
//! - [`model`]: schemata, properties, inheritance, edges ([`model::model`] is the shared instance).
//! - [`types`]: the 20 property types and [`types::PropertyType::clean`].
//! - [`normalize`]: one function per identifier kind.
//! - [`props`]: [`props::clean_props`], [`props::caption`], [`props::pivot_forms`].
//! - [`identity`]: [`identity::entity_id`], [`identity::fingerprint`], [`identity::strong_key`].
//! - [`phone`]: libphonenumber's reading, region, type and formats of a number.
//! - [`names`]: [`names::pick_name`]. [`territory`]: the country list.
//! - [`pyurl`]: Python's `urlsplit`, `parse_qsl`, `urlencode` and `urlunsplit` as the reference uses
//!   them (adapters read result links with it).

mod data;
pub mod identity;
mod idna;
pub mod model;
pub mod names;
pub mod normalize;
pub mod phone;
pub mod props;
mod psl;
mod pyip;
mod pystr;
pub mod pyurl;
pub mod territory;
pub mod types;

pub use data::VERSIONS;
pub use identity::{
    IdentityError, entity_id, fingerprint, numbers_are_national, record_id, register_number, strong_key,
};
pub use model::{Model, Property, Schema, model};
pub use normalize::NormalizationError;
pub use props::{CleanValue, InvalidProps, Props, caption, clean_props, pivot_forms, value_norm};
pub use types::PropertyType;
