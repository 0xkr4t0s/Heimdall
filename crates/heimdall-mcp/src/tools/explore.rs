//! The graph query (docs/03 §10, ADR-0056) as tools: which entities, how many of each, and the types
//! and properties a query can name.
//!
//! `heimdall-explore` holds the query to the cases it is given, whatever it says. Here those are the
//! cases that hosted models may see.

use heimdall_explore::query::{Count, Find, Of, Set, Sort, Test, View};
use heimdall_explore::routes::{counts_out, page_out};
use heimdall_explore::{Asked, ExploreError, run, vocabulary::vocabulary};
use heimdall_http::LocPart;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::reads::{HOSTED, NO_CASE, fitting, open_to_models};
use super::{Done, Failed, Outcome, explained};

impl From<ExploreError> for Failed {
    fn from(error: ExploreError) -> Self {
        match error {
            ExploreError::Invalid(mut errors) => {
                for error in &mut errors {
                    // Where the query and the view stand in a request of the API; here they are the
                    // arguments themselves.
                    if matches!(error.loc.first(), Some(LocPart::Key(key)) if key == "find" || key == "body")
                    {
                        error.loc.remove(0);
                    }
                }
                Self::Refused(explained("the query doesn't fit:", &errors))
            }
            ExploreError::Refused { detail, .. } => Self::Refused(detail),
            ExploreError::TooSlow => Self::Refused(error.to_string()),
            ExploreError::Database(_) | ExploreError::Audit(_) => Self::Broken(error.to_string()),
        }
    }
}

/// The texts under `key` anywhere in `query`. No test has a value of its own under `case` or `saved`,
/// so these are the cases and the saved sets that it names.
fn named<'a>(query: &'a Value, key: &str, out: &mut Vec<&'a str>) {
    match query {
        Value::Array(items) => items.iter().for_each(|item| named(item, key, out)),
        Value::Object(map) => {
            for (name, value) in map {
                match value {
                    Value::String(text) if name == key => out.push(text),
                    Value::Array(items) if name == key => out.extend(items.iter().filter_map(Value::as_str)),
                    _ => {}
                }
                named(value, key, out);
            }
        }
        _ => {}
    }
}

/// Entities that pass every test, in the cases that hosted models may see.
async fn asked(conn: &mut PgConnection, case_id: Option<&str>, of: Of, tests: Vec<Value>) -> Outcome<Asked> {
    let scope: Vec<String> = match case_id {
        Some(id) => vec![open_to_models(&mut *conn, id).await?.id],
        None => {
            sqlx::query_scalar!(r#"SELECT id FROM core."case" WHERE llm_policy = $1"#, HOSTED)
                .fetch_all(&mut *conn)
                .await?
        }
    };
    let tests = Value::Array(tests);
    let (mut cases, mut saved) = (Vec::new(), Vec::new());
    named(&tests, "case", &mut cases);
    named(&tests, "saved", &mut saved);
    if !saved.is_empty() {
        // One can come from a case that isn't open, and what it finds would tell what it asks.
        return Err(Failed::refused("saved sets are the operator's; write their tests out instead"));
    }
    for id in cases {
        // A case that isn't open and one that isn't there have to look the same.
        if !scope.iter().any(|open| open == id) {
            return Err(Failed::refused(if case_id.is_some() {
                "where names another case than case_id; leave one of them out"
            } else {
                NO_CASE
            }));
        }
    }
    let tests: Vec<Test> = serde_json::from_value(tests)
        .map_err(|e| Failed::refused(format!("where holds something that isn't a test: {e}")))?;
    let set = Set::Find(Find { of, tests });
    run::tune(&mut *conn).await?;
    Ok(Asked::new(conn, &set, &[], Some(scope)).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindEntities {
    case_id: Option<String>,
    #[serde(default)]
    of: Of,
    #[serde(default, rename = "where")]
    tests: Vec<Value>,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    sort: Vec<Sort>,
    cursor: Option<String>,
    limit: Option<u32>,
}

pub async fn find_entities(conn: &mut PgConnection, find: FindEntities) -> Outcome<Done> {
    let asked = asked(&mut *conn, find.case_id.as_deref(), find.of, find.tests).await?;
    let view = View { columns: find.columns, sort: find.sort };
    let cursor = find.cursor.as_deref().filter(|c| !c.is_empty());
    let limit = find.limit.unwrap_or(25).clamp(1, 100) as usize;
    let mut out = page_out(run::page(&mut *conn, &asked, &view, limit, cursor).await?);
    let items = out["items"].as_array().cloned().unwrap_or_default();
    let (kept, cut) = fitting(items);
    if cut {
        // Asked again for as many as fit, so that the cursor starts after the last of them.
        out = page_out(run::page(&mut *conn, &asked, &view, kept.len(), cursor).await?);
    }
    Ok(within(find.case_id.as_deref(), &out))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountEntities {
    case_id: Option<String>,
    #[serde(default)]
    of: Of,
    #[serde(default, rename = "where")]
    tests: Vec<Value>,
    by: Vec<Count>,
    limit: Option<u32>,
}

pub async fn count_entities(conn: &mut PgConnection, count: CountEntities) -> Outcome<Done> {
    let asked = asked(&mut *conn, count.case_id.as_deref(), count.of, count.tests).await?;
    let limit = count.limit.unwrap_or(20).clamp(1, 50) as usize;
    let counts = run::counts(&mut *conn, &asked, &count.by, limit).await?;
    Ok(within(count.case_id.as_deref(), &counts_out(count.by, counts)))
}

fn within(case_id: Option<&str>, out: &Value) -> Done {
    let done = Done::json(out);
    match case_id {
        Some(id) => done.of_case(id),
        None => done,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetTypes {
    #[serde(rename = "type")]
    name: Option<String>,
}

pub fn get_entity_types(asked: &GetTypes) -> Outcome<Done> {
    let all = vocabulary();
    let Some(name) = asked.name.as_deref() else {
        let list = |links: bool| -> Vec<&str> {
            all.types.iter().filter(|t| t.link.is_some() == links).map(|t| t.name).collect()
        };
        return Ok(Done::json(&json!({"things": list(false), "links": list(true)})));
    };
    let Some(found) = all.types.iter().find(|t| t.name == name) else {
        return Err(Failed::refused(format!("there is no type {name}; without type, this lists them all")));
    };
    let kinds: Vec<&str> =
        all.types.iter().filter(|t| t.kind_of.contains(&found.name)).map(|t| t.name).collect();
    let properties: Vec<Value> = all
        .properties
        .iter()
        .filter(|p| p.of == found.name || found.kind_of.contains(&p.of))
        .map(|p| json!({"name": p.name, "label": p.label, "kind": p.kind, "names_a": p.range}))
        .collect();
    Ok(Done::json(&json!({
        "type": found.name,
        "label": found.label,
        "is_a": found.kind_of,
        "kinds_of_it": kinds,
        "ends": found.link,
        "properties": properties,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_gives_up_every_case_and_saved_set_it_names() {
        let query = json!([
            {"case": ["A"]},
            {"not": {"any": [{"in": {"find": {"where": [{"case": ["B"]}]}}}, {"in": {"saved": "S"}}]}},
            {"linked": {"to": {"find": {"where": [{"all": [{"case": ["C", "D"]}]}]}}, "link": [{"case": ["E"]}]}},
            {"value": {"props": ["name"], "is": ["case", "saved"]}},
        ]);
        let (mut cases, mut saved) = (Vec::new(), Vec::new());
        named(&query, "case", &mut cases);
        named(&query, "saved", &mut saved);
        cases.sort_unstable();
        assert_eq!((cases, saved), (vec!["A", "B", "C", "D", "E"], vec!["S"]));
    }
}
