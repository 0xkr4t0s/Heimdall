//! Searches of the graph: the typed query (GRAPH-011), connections (GRAPH-012) and one thing across cases
//! (GRAPH-013), as `heimdall-explore` answers them. It holds each to the cases it is given.

use async_trait::async_trait;
use heimdall_explore::query::{Chains, Connected, Count, Set, Sort, View};
use heimdall_explore::routes::{chains_out, connected_out, counts_out, moment, page_out};
use heimdall_explore::{Asked, across, chains, connected, run, vocabulary::vocabulary};
use heimdall_http::FieldError;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{Found, ReadTool, ToolError, checked, no_case, typed, wrong};
use crate::shape::fits;

const PAGE: i64 = 25;
const MOST_PAGE: i64 = 50;
const BUCKETS: i64 = 20;
const MOST_BUCKETS: i64 = 50;
const CHAINS: i64 = 10;

/// The texts under `key` anywhere in a query. No test has a value of its own under `case` or `saved`, so
/// these are the cases and the saved sets that it names.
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

/// A query: an object, or the text the model wrote it in.
fn query<T: DeserializeOwned>(input: &Value) -> Result<Value, Vec<FieldError>> {
    let written = input.as_object().filter(|o| o.len() == 1).and_then(|o| o.get("query")?.as_str());
    let query = match written {
        None => input.clone(),
        Some(text) => {
            serde_json::from_str(text).map_err(|e| wrong(format!("query isn't a JSON object: {e}")))?
        }
    };
    if !query.is_object() {
        return Err(wrong("a query is an object"));
    }
    typed::<T>(&query)?;
    Ok(query)
}

fn query_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"query": {"type": "string", "description": "The query, as a JSON object."}},
        "required": ["query"],
        "additionalProperties": false,
    })
}

/// Refuses a query that names a case it may not use, or a saved set.
fn walled(scope: &[String], query: &Value) -> Result<(), ToolError> {
    let (mut cases, mut saved) = (Vec::new(), Vec::new());
    named(query, "case", &mut cases);
    named(query, "saved", &mut saved);
    if !saved.is_empty() {
        // It can come from a case that is left out, and what it finds would tell what it asks.
        return Err(ToolError::refused("a saved set can't be used here; write its tests out"));
    }
    match cases.into_iter().find(|id| !scope.iter().any(|open| open == id)) {
        Some(id) => Err(no_case(id)),
        None => Ok(()),
    }
}

fn most(limit: Option<i64>, default: i64, max: i64) -> usize {
    usize::try_from(limit.unwrap_or(default).clamp(1, max)).unwrap_or(1)
}

pub struct Find;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindIn {
    set: Set,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    sort: Vec<Sort>,
    limit: Option<i64>,
    cursor: Option<String>,
}

#[async_trait]
impl ReadTool for Find {
    fn name(&self) -> &'static str {
        "find"
    }

    fn description(&self) -> &'static str {
        r#"The entities that pass a set of tests, with the values you ask for and who says them. `total` is how many there are in all. For "the accounts of people from Russia" or "domains registered since May that share an address".

query: {"set": SET, "columns": ["email", "country"], "sort": [{"by": {"field": "last_seen"}, "desc": true}], "limit": 25, "cursor": "next_cursor of the page before"}. Only set is required; columns are properties (at most 10); limit is at most 50; sort takes {"prop": "birthDate"} or a field of caption, type, case, first_seen, last_seen, updated.

SET is {"find": {"where": [TEST, ...]}}, which keeps what passes every test, or {"ids": ["<entity id>", ...]}. Relationships (Ownership, Directorship...) are entities of their own and are found only with {"find": {"of": "links", "where": [...]}}.

A TEST is an object with one key:
- {"type": {"is": ["Person"]}}: of this type or a kind of it.
- {"value": {...}}: has one value of which everything given is true. Which value: props (["email"]) or kinds (["country"], ["name"]). What it is: is ([...], compared without case and accents; Russia finds ru), contains, starts_with, or from and to for a date ("1980-05") or number ("maybe": true also takes dates known only roughly). Who says so: sources (["ti_rdap"], "operator"), evidence (["P-..."]), first_seen and last_seen ({"from": ..., "to": ...}), min_confidence.
- {"linked": {"by": ["owner"], "to": SET, "direction": "out" or "in", "link": [TEST], "at_least": 2}}: linked to something in SET by one of these relationships or properties. All of it is optional.
- {"in": SET}, {"mark": ["checked"]} (needs_you, not_checked, checked, ruled_out), {"case": ["<case id>"]}.
- {"all": [TEST, ...]}, {"any": [TEST, ...]}, {"not": TEST}.
An error says which test is wrong and what would fit."#
    }

    fn schema(&self) -> Value {
        query_schema()
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        query::<FindIn>(input)
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        walled(scope, input)?;
        let find: FindIn = checked(input)?;
        let asked = Asked::new(&mut *conn, &find.set, &["set".into()], Some(scope.to_vec())).await?;
        let view = View { columns: find.columns, sort: find.sort };
        let cursor = find.cursor.as_deref().filter(|c| !c.is_empty());
        let mut limit = most(find.limit, PAGE, MOST_PAGE);
        loop {
            let page = page_out(run::page(&mut *conn, &asked, &view, limit, cursor).await?);
            if limit == 1 || fits(&page) {
                return Ok(page.into());
            }
            // Fewer, asked for again, so that the cursor starts after the last one shown.
            limit /= 2;
        }
    }
}

pub struct CountBy;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CountIn {
    set: Set,
    by: Vec<Count>,
    limit: Option<i64>,
}

#[async_trait]
impl ReadTool for CountBy {
    fn name(&self) -> &'static str {
        "count"
    }

    fn description(&self) -> &'static str {
        r#"How many entities of a set have each value of something. For "how many domains per registrar" or "in which months were these accounts made".

query: {"set": SET, "by": [{"by": {"prop": "country"}}, {"by": {"field": "type"}}, {"by": {"prop": "createdAt"}, "per": "month"}], "limit": 20}. SET is as in find; {"find": {"where": []}} is everything. A field is one of type, case, source, mark, prop, first_seen, last_seen; per is year, month or day, for dates. limit (at most 50) is how many values are listed for each count, the most frequent first. `total` is the size of the set."#
    }

    fn schema(&self) -> Value {
        query_schema()
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        query::<CountIn>(input)
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        walled(scope, input)?;
        let count: CountIn = checked(input)?;
        let asked = Asked::new(&mut *conn, &count.set, &["set".into()], Some(scope.to_vec())).await?;
        let limit = most(count.limit, BUCKETS, MOST_BUCKETS);
        let counts = run::counts(&mut *conn, &asked, &count.by, limit).await?;
        Ok(Found { result: counts_out(count.by, counts), of_all: true, outside: None })
    }
}

pub struct FindChains;

#[async_trait]
impl ReadTool for FindChains {
    fn name(&self) -> &'static str {
        "find_chains"
    }

    fn description(&self) -> &'static str {
        r#"How things are connected: the shortest chains of links between something in one set and something in another, with who says each link. For "how is Anna connected to the port company".

query: {"from": SET, "to": SET, "max_links": 4, "longer": 1, "by": ["owner"], "avoid": SET, "through": ["<entity id>"], "limit": 10}. SET is as in find. Only from is required; without to, it is how the things in from are connected with each other. longer also takes chains that are longer than the shortest. Things that connect everything are gone round and listed as hubs; name one in through to allow it. No chain means none of up to `searched` links."#
    }

    fn schema(&self) -> Value {
        query_schema()
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        query::<Chains>(input)
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        walled(scope, input)?;
        let mut query: Chains = checked(input)?;
        query.limit.get_or_insert(CHAINS);
        let found = chains::chains(&mut *conn, &query, &[], Some(scope.to_vec())).await?;
        Ok(chains_out(found).into())
    }
}

pub struct MostConnected;

#[async_trait]
impl ReadTool for MostConnected {
    fn name(&self) -> &'static str {
        "most_connected"
    }

    fn description(&self) -> &'static str {
        r#"The things of a set by how many different things they are linked to, the most first, with the kinds of link. For "who owns the most companies".

query: {"set": SET, "to": SET, "by": ["owner"], "direction": "out", "limit": 20}. SET is as in find. Only set is required; with to, only links to something in that set count. limit is at most 50."#
    }

    fn schema(&self) -> Value {
        query_schema()
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        query::<Connected>(input)
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        walled(scope, input)?;
        let query: Connected = checked(input)?;
        let limit = most(query.limit, BUCKETS, MOST_BUCKETS);
        let ranked = connected::connected(&mut *conn, &query, limit, &[], Some(scope.to_vec())).await?;
        Ok(connected_out(ranked).into())
    }
}

pub struct OneThing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OneThingIn {
    entity_id: String,
    at: Option<String>,
}

#[async_trait]
impl ReadTool for OneThing {
    fn name(&self) -> &'static str {
        "look_at"
    }

    fn description(&self) -> &'static str {
        "Everything about one entity: every value with who says it, since when and in which case, the values that contradict each other, its links, the notes on it, and what is the same thing in the other cases of this question. Take the id from another result. With `at`, as Heimdall had it on that past date, and what changed since."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "entity_id": {"type": "string"},
                "at": {"type": "string", "description": "A past date, such as 2026-05-01."},
            },
            "required": ["entity_id"],
            "additionalProperties": false,
        })
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        let one: OneThingIn = typed(input)?;
        if let Some(at) = &one.at {
            moment(at).map_err(|e| vec![FieldError::new(["input", "at"], e.to_string())])?;
        }
        Ok(input.clone())
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        scope: &[String],
        input: &Value,
    ) -> Result<Found, ToolError> {
        let one: OneThingIn = checked(input)?;
        let at = one.at.as_deref().map(moment).transpose()?;
        let found = across::across(&mut *conn, &one.entity_id, &Some(scope.to_vec()), at).await?;
        let found = serde_json::to_value(&found).map_err(|e| ToolError::Broken(e.to_string()))?;
        Ok(found.into())
    }
}

pub struct ListTypes;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListTypesIn {
    #[serde(rename = "type")]
    name: Option<String>,
}

#[async_trait]
impl ReadTool for ListTypes {
    fn name(&self) -> &'static str {
        "list_types"
    }

    fn description(&self) -> &'static str {
        "The types of entity and relationship that searches can name; with `type`, that type's properties, what it is a kind of, and for a relationship what it links."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {"type": {"type": "string"}},
            "required": [],
            "additionalProperties": false,
        })
    }

    fn check(&self, input: &Value) -> Result<Value, Vec<FieldError>> {
        typed::<ListTypesIn>(input)?;
        Ok(input.clone())
    }

    async fn read(&self, _: &mut PgConnection, _: &[String], input: &Value) -> Result<Found, ToolError> {
        let asked: ListTypesIn = checked(input)?;
        let all = vocabulary();
        let Some(name) = asked.name else {
            let list = |links: bool| -> Vec<&str> {
                all.types.iter().filter(|t| t.link.is_some() == links).map(|t| t.name).collect()
            };
            return Ok(json!({"things": list(false), "links": list(true)}).into());
        };
        let Some(found) = all.types.iter().find(|t| t.name == name) else {
            return Err(ToolError::refused(format!(
                "there is no type {name}; without type, this lists them all"
            )));
        };
        let kinds: Vec<&str> =
            all.types.iter().filter(|t| t.kind_of.contains(&found.name)).map(|t| t.name).collect();
        let properties: Vec<Value> = all
            .properties
            .iter()
            .filter(|p| p.of == found.name || found.kind_of.contains(&p.of))
            .map(|p| json!({"name": p.name, "label": p.label, "kind": p.kind, "names_a": p.range}))
            .collect();
        Ok(json!({
            "type": found.name,
            "label": found.label,
            "is_a": found.kind_of,
            "kinds_of_it": kinds,
            "ends": found.link,
            "properties": properties,
        })
        .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai015_a_query_is_stored_as_the_api_takes_it() {
        let set = json!({"find": {"where": [{"type": {"is": ["Person"]}}]}});
        let query = json!({"set": set, "limit": 5});
        assert_eq!(Find.check(&json!({"query": query.to_string()})).unwrap(), query);
        // The operator's change comes as the query itself.
        assert_eq!(Find.check(&query).unwrap(), query);
        for wrong in [json!({"query": "people"}), json!({"query": "[]"}), json!({"set": 1}), json!([])] {
            assert!(Find.check(&wrong).is_err(), "{wrong}");
        }
        assert!(OneThing.check(&json!({"entity_id": "e", "at": "soon"})).is_err());
    }

    #[test]
    fn ai015_a_query_can_name_only_the_cases_it_may_use() {
        let scope = ["A".to_owned()];
        let deep = |case: &str| json!({"set": {"find": {"where": [{"not": {"linked": {"to": {"find": {"where": [{"case": [case]}]}}}}}]}}});
        assert!(walled(&scope, &deep("A")).is_ok());
        assert!(walled(&scope, &deep("B")).unwrap_err().to_string().contains("no case B among"));
        assert!(walled(&scope, &json!({"set": {"saved": "S"}})).is_err());
        assert!(walled(&scope, &json!({"value": {"is": ["case", "saved"]}})).is_ok());
    }
}
