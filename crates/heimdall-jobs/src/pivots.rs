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
//! - An FtM or `Hd*` schema name: the entity's caption, for entities of that schema or one
//!   extending it.
//!
//! Only inputs the adapter's input model accepts are offered.

use std::collections::HashMap;
use std::sync::LazyLock;

use heimdall_adapter_sdk::Registry;
use heimdall_ftm::model::model;
use heimdall_graph::models::{Entity, Statement};
use heimdall_graph::queries::statements_of;
use regex::Regex;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::adapter_state::{AdapterState, adapter_state};

/// Statement types that give pivot values besides the caption.
pub const PIVOT_TYPES: [&str; 4] = ["url", "phone", "checksum", "email"];
pub const MEDIA_KINDS: [(&str, &str); 4] =
    [("image/", "Image"), ("video/", "Video"), ("audio/", "Audio"), ("text/", "Text")];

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
    for st in statements {
        if !matches!(st.ai_status.as_deref(), None | Some("accepted")) {
            continue;
        }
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
            for (prefix, kind) in MEDIA_KINDS {
                if mime.starts_with(prefix) {
                    add(kind, &sha);
                }
            }
            add("Evidence", &sha);
        }
    }
    Ok(out)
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
                input: raw,
                enabled: state.enabled,
                off_reason: state.reason.clone(),
                noisy: reg.adapter.noisy(&input),
            });
        }
    }
    Ok(out)
}
