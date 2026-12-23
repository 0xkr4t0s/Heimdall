//! Pivots (GRAPH-007): the adapters that can take an entity as input, each with the input that
//! runs it, so the graph view can start them in one click (as a plain job, 07 §2). Port of
//! `jobs/pivots.py`.
//!
//! An adapter offers pivots through `[pivot]` in its adapter.toml (04 §4), which maps an input kind
//! to the field of its input that receives the value:
//!
//! - `Url`, `Phone`: each value of the entity of that type.
//! - `Image`, `Video`, `Audio`, `Text`, `Evidence`: the case's evidence item an entity stands for, named by
//!   its SHA-256 in `contentHash`; the kind follows the item's MIME type, and `Evidence` takes any
//!   live item.
//! - `EmailAddress`: each email-typed value of the entity (FtM's `Email` schema is a message).
//! - `CompanyId`: what identifies a company in its register, as 03 §3 writes it: `lei:<LEI>` and
//!   `<jurisdiction>:<registration number>`.
//! - `NumberPlate`: a `Vehicle`'s registration number with its country, `gb:AB12CDE`.
//! - An FtM or `Hd*` schema name: the entity's caption, for entities of that schema or one
//!   extending it.
//!
//! Only inputs the adapter's input model accepts are offered.

use std::collections::HashMap;
use std::sync::LazyLock;

use heimdall_adapter_sdk::{DynAdapter, Registry, ValidInput};
use heimdall_core::plates::normalize as normalize_plate;
use heimdall_ftm::model::model;
use heimdall_ftm::normalize::lei;
use heimdall_ftm::{Props, register_number};
use heimdall_graph::models::{Entity, Statement};
use heimdall_graph::queries::statements_of;
use regex::Regex;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::adapter_state::{AdapterState, adapter_state};

/// Statement types that give pivot values besides the caption.
pub const PIVOT_TYPES: [&str; 6] = ["url", "phone", "checksum", "email", "identifier", "country"];
pub const MEDIA_KINDS: [(&str, &str); 4] =
    [("image/", "Image"), ("video/", "Video"), ("audio/", "Audio"), ("text/", "Text")];

/// What [`company_ids`] reads.
const COMPANY_PROPS: [&str; 3] = ["leiCode", "jurisdiction", "registrationNumber"];
/// What [`number_plates`] reads.
const PLATE_PROPS: [&str; 2] = ["country", "registrationNumber"];

static SHA256: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new("^[0-9a-f]{64}$").unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PivotValue {
    pub kind: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pivot {
    pub adapter: String,
    pub title: String,
    pub kind: String,
    pub value: String,
    pub input: Map<String, Value>,
    pub enabled: bool,
    pub off_reason: Option<String>,
    pub noisy: bool,
    /// `input` as a run stores it: with the values the adapter rewrites, an address or a domain,
    /// written its way. What [`crate::last_run`] looks for.
    pub stored: Map<String, Value>,
}

/// `raw`, each value as the adapter's own input holds it.
pub(crate) fn as_stored(
    adapter: &dyn DynAdapter,
    checked: &ValidInput,
    raw: &Map<String, Value>,
) -> Map<String, Value> {
    let dumped = adapter.dump_input(checked);
    let of =
        |name: &String, given: &Value| dumped.as_ref().and_then(|d| d.get(name)).unwrap_or(given).clone();
    raw.iter().map(|(name, given)| (name.clone(), of(name, given))).collect()
}

/// The input kinds an evidence item of this type is, the narrowest first.
pub fn evidence_kinds(mime: &str) -> Vec<&'static str> {
    let of_type = MEDIA_KINDS.iter().filter(|(prefix, _)| mime.starts_with(prefix)).map(|(_, kind)| *kind);
    of_type.chain(["Evidence"]).collect()
}

/// Every value of the entity an adapter could pivot from, by kind. AI proposals and retracted
/// statements give none (AI-001). `statements`: the entity's cluster statements, when the caller
/// already has them (at least those of [`PIVOT_TYPES`]).
pub async fn pivot_values(
    conn: &mut PgConnection,
    entity: &Entity,
    statements: Option<&[Statement]>,
) -> Result<Vec<PivotValue>, heimdall_graph::GraphError> {
    let mut out: Vec<PivotValue> = Vec::new();
    let mut add = |kind: &str, value: &str| {
        if !out.iter().any(|p| p.kind == kind && p.value == value) {
            out.push(PivotValue { kind: kind.to_owned(), value: value.to_owned() });
        }
    };
    if let Some(schema) = model().get(&entity.schema)
        && !entity.caption.is_empty()
    {
        for name in &schema.schemata {
            add(name, &entity.caption);
        }
    }
    let loaded;
    let statements = match statements {
        Some(s) => s,
        None => {
            loaded = statements_of(&mut *conn, &entity.id, false).await?;
            &loaded
        }
    };
    let mut hashes: Vec<String> = Vec::new();
    let live = || statements.iter().filter(|st| matches!(st.ai_status.as_deref(), None | Some("accepted")));
    for company in company_ids(live()) {
        add("CompanyId", &company);
    }
    if entity.schema == "Vehicle" {
        for plate in number_plates(live()) {
            add("NumberPlate", &plate);
        }
    }
    for st in live() {
        if st.prop_type == "url" {
            add("Url", &st.value);
        } else if st.prop_type == "phone" {
            add("Phone", &st.value);
        } else if st.prop_type == "email" {
            add("EmailAddress", &st.value);
        } else if st.prop_type == "checksum" && SHA256.is_match(&st.value.to_lowercase()) {
            hashes.push(st.value.to_lowercase());
        }
    }
    if !hashes.is_empty() {
        let mut items = sqlx::query!(
            "SELECT sha256, mime FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND deleted_at IS NULL",
            entity.case_id,
            &hashes,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| (r.sha256, r.mime))
        .collect::<Vec<_>>();
        items.sort();
        for (sha, mime) in items {
            for kind in evidence_kinds(&mime) {
                add(kind, &sha);
            }
        }
    }
    Ok(out)
}

/// `lei:…` and `gb:00445790` for each company an entity's statements identify. A number is read with
/// the jurisdiction of the same member of a merged cluster, never with another's.
fn company_ids<'a>(statements: impl Iterator<Item = &'a Statement>) -> Vec<String> {
    let members = by_member(statements, &COMPANY_PROPS);
    let leis = members.iter().flat_map(|(_, p)| p.get("leiCode")).filter_map(|v| lei(v).ok());
    let mut out: Vec<String> = leis.map(|lei| format!("lei:{lei}")).collect();
    out.extend(members.iter().filter_map(|(_, props)| register_number(props)));
    out
}

/// `gb:AB12CDE` for each plate of a vehicle whose country is known. With two countries the plate's isn't.
fn number_plates<'a>(statements: impl Iterator<Item = &'a Statement>) -> Vec<String> {
    let members = by_member(statements, &PLATE_PROPS);
    let plates = members.iter().filter_map(|(_, props)| {
        let mut countries = props.get("country").to_vec();
        countries.dedup();
        let [country] = countries.as_slice() else { return None };
        let numbers = props.get("registrationNumber").iter();
        Some(numbers.filter_map(|n| Some(format!("{country}:{}", normalize_plate(n)?))).collect::<Vec<_>>())
    });
    plates.flatten().collect()
}

/// Those properties of each member of a merged cluster.
fn by_member<'a>(statements: impl Iterator<Item = &'a Statement>, wanted: &[&str]) -> Vec<(&'a str, Props)> {
    let mut members: Vec<(&str, Props)> = Vec::new();
    for st in statements.filter(|st| wanted.contains(&st.prop.as_str())) {
        let at = members.iter().position(|(id, _)| *id == st.entity_id).unwrap_or_else(|| {
            members.push((&st.entity_id, Props::new()));
            members.len() - 1
        });
        let mut values = members[at].1.get(&st.prop).to_vec();
        values.push(st.value.clone());
        members[at].1.set(st.prop.as_str(), values);
    }
    members
}

/// The pivots for an entity, one per (adapter, value), adapters in the registry's (name) order.
/// Adapters that are off are listed with the reason. `states` caches each adapter's state across
/// calls.
pub async fn pivots_for(
    conn: &mut PgConnection,
    registry: &Registry,
    entity: &Entity,
    statements: Option<&[Statement]>,
    states: &mut HashMap<String, AdapterState>,
) -> Result<Vec<Pivot>, heimdall_graph::GraphError> {
    let values = pivot_values(&mut *conn, entity, statements).await?;
    let mut out = Vec::new();
    for reg in registry.iter() {
        let meta = reg.adapter.meta();
        if meta.pivot.is_empty() {
            continue;
        }
        for pv in &values {
            let Some(field) = meta.pivot.get(&pv.kind) else { continue };
            let mut raw = Map::new();
            raw.insert(field.clone(), Value::String(pv.value.clone()));
            let Ok(input) = reg.adapter.validate_input(&Value::Object(raw.clone())) else { continue };
            if !states.contains_key(reg.name()) {
                let state = adapter_state(&mut *conn, reg).await?;
                states.insert(reg.name().to_owned(), state);
            }
            let state = &states[reg.name()];
            out.push(Pivot {
                adapter: reg.name().to_owned(),
                title: meta.title.clone(),
                kind: pv.kind.clone(),
                value: pv.value.clone(),
                stored: as_stored(reg.adapter.as_ref(), &input, &raw),
                input: raw,
                enabled: state.enabled,
                off_reason: state.reason.clone(),
                noisy: reg.adapter.noisy(&input),
            });
        }
    }
    Ok(out)
}
