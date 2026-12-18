//! Edges derived from one entity's entity-typed statements (03 §4, ADR-0020). Pure, no I/O.
//!
//! An edge schema (FtM `edge: true`, e.g. `Ownership`, `HdResolvesTo`) becomes one edge per
//! (source, target) pair, labelled by the interval entity. Any other entity-typed property
//! (`UserAccount.owner`, `HdMediaFrame.sourceMedia`, an edge entity's `proof`) becomes an edge from
//! the entity holding it to the entity it names, labelled by the property.

use heimdall_ftm::{PropertyType, model};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeSpec {
    pub source_id: String,
    pub target_id: String,
    pub rel_entity_id: Option<String>,
    pub schema: String,
    pub prop: Option<String>,
    pub directed: bool,
}

/// `values` are the entity's live (prop, value) pairs; only entity-typed ones produce edges.
pub fn edges_for<P: AsRef<str>, V: AsRef<str>>(
    schema_name: &str,
    entity_id: &str,
    values: &[(P, V)],
) -> Vec<EdgeSpec> {
    let Some(schema) = model().get(schema_name) else { return Vec::new() };
    // Each entity-typed property with its distinct values, in the order first seen.
    let mut refs: Vec<(&str, Vec<&str>)> = Vec::new();
    for (prop_name, value) in values {
        let (prop_name, value) = (prop_name.as_ref(), value.as_ref());
        let Some(prop) = schema.get(prop_name) else { continue };
        if prop.prop_type != PropertyType::Entity {
            continue;
        }
        match refs.iter_mut().find(|(name, _)| *name == prop_name) {
            Some((_, list)) if list.contains(&value) => {}
            Some((_, list)) => list.push(value),
            None => refs.push((prop_name, vec![value])),
        }
    }
    let of = |name: &str| refs.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_slice()).unwrap_or(&[]);
    let mut out = Vec::new();
    let mut paired: Vec<&str> = Vec::new();
    if let (true, Some(source), Some(target)) = (schema.edge, &schema.edge_source, &schema.edge_target) {
        paired = vec![source.as_str(), target.as_str()];
        for s in of(source) {
            for t in of(target) {
                out.push(EdgeSpec {
                    source_id: (*s).to_owned(),
                    target_id: (*t).to_owned(),
                    rel_entity_id: Some(entity_id.to_owned()),
                    schema: schema.name.clone(),
                    prop: None,
                    directed: schema.edge_directed,
                });
            }
        }
    }
    for (prop_name, targets) in &refs {
        if paired.contains(prop_name) {
            continue;
        }
        out.extend(targets.iter().map(|t| EdgeSpec {
            source_id: entity_id.to_owned(),
            target_id: (*t).to_owned(),
            rel_entity_id: None,
            schema: schema.name.clone(),
            prop: Some((*prop_name).to_owned()),
            directed: true,
        }));
    }
    out
}

/// Interval schemata (`Ownership`, `HdResolvesTo`...): drawn as edges, never as nodes. Sorted.
pub fn edge_schemata() -> Vec<String> {
    model().edge_schemata().into_iter().map(str::to_owned).collect()
}
