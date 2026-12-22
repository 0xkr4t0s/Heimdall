//! The graph against what the Python reference did (docs/08 §8 rule 2). Fixtures come from
//! `scripts/rust_parity/graph_fixtures.py`: `pure.json` (statement keys, edges, schema
//! compatibility) and `scenarios.json` (sequences of writes, merges, undo, splits, decisions and
//! reads, with Python's answers and the state it left). Each scenario is replayed on a fresh
//! database and must give the same answers and leave the same rows. `GRAPH_PARITY_DIR` points at a
//! set generated elsewhere (`graph_fixtures.py --random N --seed S --out DIR`).
#![allow(clippy::unwrap_used)]
// Rows are read as plain tuples, one shape per table dumped.
#![allow(clippy::type_complexity)]

use std::collections::{BTreeSet, HashMap};

use std::path::PathBuf;

use heimdall_ftm::Props;
use heimdall_graph::service::{self, Citations, Origin, Source, WriteOptions};
use heimdall_graph::{GraphError, crosscase, edges, proposals, queries, resolution};
use heimdall_store::sqlx::{self, PgConnection};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use regex::Regex;
use serde_json::{Map, Value, json};

const CASES: [(&str, &str); 2] = [("A", "01JCASEA000000000000000000"), ("B", "01JCASEB000000000000000000")];
const RUNS: [(&str, &str); 3] = [
    ("A", "01JRUNA0000000000000000001"),
    ("A2", "01JRUNA0000000000000000002"),
    ("B", "01JRUNB0000000000000000001"),
];
const FIXED: [&str; 7] = [
    "01JCASEA000000000000000000",
    "01JCASEB000000000000000000",
    "01JJOBA0000000000000000000",
    "01JJOBB0000000000000000000",
    "01JRUNA0000000000000000001",
    "01JRUNA0000000000000000002",
    "01JRUNB0000000000000000001",
];
const SETUP: [&str; 4] = [
    "INSERT INTO core.case (id, title) VALUES ('01JCASEA000000000000000000', 'Case A'), ('01JCASEB000000000000000000', 'Case B')",
    "INSERT INTO jobs.job (id, case_id, input) VALUES ('01JJOBA0000000000000000000', '01JCASEA000000000000000000', '{}'), \
     ('01JJOBB0000000000000000000', '01JCASEB000000000000000000', '{}')",
    "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue) VALUES \
     ('01JRUNA0000000000000000001', '01JJOBA0000000000000000000', 'ai_extract', '1', 'x', '{}', 'ai'), \
     ('01JRUNA0000000000000000002', '01JJOBA0000000000000000000', 'ai_extract', '1', 'x', '{}', 'ai'), \
     ('01JRUNB0000000000000000001', '01JJOBB0000000000000000000', 'ai_extract', '1', 'x', '{}', 'ai')",
    "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin) VALUES \
     ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '01JCASEA000000000000000000', 1, 'text/plain', now(), 'upload'), \
     ('bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', '01JCASEB000000000000000000', 1, 'text/plain', now(), 'upload')",
];

fn fixture(name: &str) -> Value {
    let dir = std::env::var("GRAPH_PARITY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

fn case(op: &Value) -> &'static str {
    let name = op.get("case").and_then(Value::as_str).unwrap_or("A");
    CASES.iter().find(|(k, _)| *k == name).unwrap().1
}

fn run_id(name: &str) -> &'static str {
    RUNS.iter().find(|(k, _)| *k == name).unwrap().1
}

fn evidence(name: &str) -> String {
    match name {
        "A" => "a".repeat(64),
        _ => "b".repeat(64),
    }
}

fn s(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

#[test]
fn pure_functions_match_python() {
    let pure = fixture("pure.json");
    for case in pure["keys"].as_array().unwrap() {
        let a = case["args"].as_array().unwrap();
        let opt = |v: &Value| v.as_str().map(str::to_owned);
        let key = service::key_of(
            a[0].as_str().unwrap(),
            a[1].as_str().unwrap(),
            a[2].as_str().unwrap(),
            a[3].as_str().unwrap(),
            opt(&a[4]).as_deref(),
            opt(&a[5]).as_deref(),
            opt(&a[6]).as_deref(),
        );
        assert_eq!(key, case["key"].as_str().unwrap(), "{a:?}");
    }
    for case in pure["edges"].as_array().unwrap() {
        let values: Vec<(String, String)> = case["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| (v[0].as_str().unwrap().to_owned(), v[1].as_str().unwrap().to_owned()))
            .collect();
        let got: Vec<Value> =
            edges::edges_for(case["schema"].as_str().unwrap(), case["entity_id"].as_str().unwrap(), &values)
                .into_iter()
                .map(|e| json!([e.source_id, e.target_id, e.rel_entity_id, e.schema, e.prop, e.directed]))
                .collect();
        assert_eq!(Value::Array(got), case["edges"], "{}", case["schema"]);
    }
    assert_eq!(json!(edges::edge_schemata()), pure["edge_schemata"]);
    for (kind, conf) in pure["confidence"].as_object().unwrap() {
        assert_eq!(service::default_confidence(kind), conf.as_f64().unwrap(), "{kind}");
    }
    for row in pure["compatible"].as_array().unwrap() {
        let got = service::compatible(row[0].as_str().unwrap(), row[1].as_str().unwrap());
        assert_eq!(json!(got), row[2], "{row:?}");
    }
}

// ---- scenarios ------------------------------------------------------------------------------

struct Runner {
    saved: HashMap<String, String>,
}

type OpResult = Result<Value, GraphError>;

impl Runner {
    async fn entity(&self, c: &mut PgConnection, r: &Value) -> String {
        if let Some(text) = r.as_str() {
            return text.to_owned();
        }
        if let Some(name) = r.get("saved") {
            return self.saved[name.as_str().unwrap()].clone();
        }
        let k = usize::try_from(r["u"].as_u64().unwrap()).unwrap();
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT id FROM graph.entity WHERE id LIKE 'hd-u-%' ORDER BY created_at, id")
                .fetch_all(&mut *c)
                .await
                .unwrap();
        rows[k - 1].clone()
    }

    async fn statement(&self, c: &mut PgConnection, sel: &Value) -> i64 {
        if let Some(id) = sel.as_i64() {
            return id;
        }
        let entity = self.entity(c, &sel["entity"]).await;
        let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
            "SELECT id, value, adapter FROM graph.statement WHERE entity_id = $1 AND prop = $2 ORDER BY id",
        )
        .bind(&entity)
        .bind(sel["prop"].as_str().unwrap())
        .fetch_all(&mut *c)
        .await
        .unwrap();
        let rows: Vec<i64> = rows
            .into_iter()
            .filter(|(_, value, adapter)| {
                sel.get("value").is_none_or(|v| v.as_str() == Some(value.as_str()))
                    && sel.get("adapter").is_none_or(|a| a.as_str() == adapter.as_deref())
            })
            .map(|(id, _, _)| id)
            .collect();
        let nth = usize::try_from(sel.get("nth").and_then(Value::as_u64).unwrap_or(0)).unwrap();
        rows.get(nth).copied().unwrap_or(999_999)
    }

    async fn merge_id(&self, c: &mut PgConnection, r: &Value) -> String {
        if let Some(text) = r.as_str() {
            return text.to_owned();
        }
        let rows: Vec<String> = sqlx::query_scalar("SELECT id FROM graph.merge_log ORDER BY ts, id")
            .fetch_all(&mut *c)
            .await
            .unwrap();
        let m = usize::try_from(r["m"].as_u64().unwrap()).unwrap();
        rows.get(m - 1).cloned().unwrap_or_else(|| "01JNOSUCHMERGE000000000000".to_owned())
    }

    async fn suggestion_id(&self, c: &mut PgConnection, r: &Value) -> String {
        if let Some(text) = r.as_str() {
            return text.to_owned();
        }
        let mut pair = [self.entity(c, &r["pair"][0]).await, self.entity(c, &r["pair"][1]).await];
        pair.sort();
        let found: Option<String> =
            sqlx::query_scalar("SELECT id FROM graph.merge_suggestion WHERE entity_a = $1 AND entity_b = $2")
                .bind(&pair[0])
                .bind(&pair[1])
                .fetch_optional(&mut *c)
                .await
                .unwrap();
        found.unwrap_or_else(|| "01JNOSUCHSUGGESTION0000000".to_owned())
    }

    async fn props(&self, c: &mut PgConnection, props: &Value) -> Props {
        let mut out = Props::new();
        for pair in props.as_array().unwrap() {
            let (prop, values) = (pair[0].as_str().unwrap(), &pair[1]);
            match values {
                Value::Array(items) => {
                    let mut list = Vec::new();
                    for item in items {
                        list.push(if item.is_object() {
                            Value::String(self.entity(c, item).await)
                        } else {
                            item.clone()
                        });
                    }
                    out.set_json(prop, &Value::Array(list));
                }
                Value::Object(_) => {
                    out.set_json(prop, &Value::String(self.entity(c, values).await));
                }
                other => {
                    out.set_json(prop, other);
                }
            }
        }
        out
    }

    async fn proposal(&self, c: &mut PgConnection, r: &Value) -> String {
        if let Some(text) = r.as_str() {
            return text.to_owned();
        }
        proposals::proposal_id(run_id(r["run"].as_str().unwrap()), &self.entity(c, &r["entity"]).await)
    }

    async fn run(&mut self, db: &heimdall_store::Database, op: &Value) -> Value {
        let mut tx = db.begin().await.unwrap();
        let got = self.op(&mut tx, op).await;
        match got {
            Ok(value) => {
                tx.commit().await.unwrap();
                value
            }
            Err(err) => {
                tx.rollback().await.unwrap();
                match err.refusal() {
                    Some((status, detail)) => json!({"error": [status, detail]}),
                    None => panic!("{op}: {err}"),
                }
            }
        }
    }

    async fn op(&mut self, c: &mut PgConnection, op: &Value) -> OpResult {
        match op["op"].as_str().unwrap() {
            "write" => self.write(c, op).await,
            "retract" => {
                let sid = self.statement(c, &op["stmt"]).await;
                let entity = match op.get("entity") {
                    Some(r) => Some(self.entity(c, r).await),
                    None => None,
                };
                let st = service::retract_statement(c, sid, "operator", entity.as_deref()).await?;
                Ok(
                    json!({"statement": st.id, "entity": st.entity_id, "retracted": st.retracted_at.is_some()}),
                )
            }
            "merge" => {
                let keep = self.entity(c, &op["keep"]).await;
                let merge = self.entity(c, &op["merge"]).await;
                let done =
                    resolution::merge(c, &keep, &merge, "operator", "merged by the operator", None).await?;
                Ok(
                    json!({"log": done.log.id, "kept": done.kept.id, "schema": done.kept.schema, "caption": done.kept.caption}),
                )
            }
            "undo" => {
                let id = self.merge_id(c, &op["merge"]).await;
                let log = resolution::undo_merge(c, &id, "operator").await?;
                Ok(json!({"log": log.id, "kept": log.kept_id, "merged": log.merged_id}))
            }
            "split" => {
                let mut ids = Vec::new();
                for sel in op["stmts"].as_array().unwrap() {
                    ids.push(self.statement(c, sel).await);
                }
                let entity = self.entity(c, &op["entity"]).await;
                let new = resolution::split(c, &entity, &ids, "operator").await?;
                if let Some(name) = op.get("save") {
                    self.saved.insert(name.as_str().unwrap().to_owned(), new.id.clone());
                }
                Ok(
                    json!({"entity": new.id, "schema": new.schema, "caption": new.caption, "fingerprint": new.fingerprint}),
                )
            }
            "decide" => {
                let sid = self.suggestion_id(c, &op["suggestion"]).await;
                let accept = op["accept"].as_bool().unwrap();
                let done = resolution::decide_suggestion(c, case(op), &sid, accept, "operator").await?;
                Ok(json!({"suggestion": done.id, "status": done.status}))
            }
            "accept" => {
                let pid = self.proposal(c, &op["proposal"]).await;
                let ids = match op.get("stmts").filter(|v| !v.is_null()) {
                    Some(list) => {
                        let mut ids = Vec::new();
                        for sel in list.as_array().unwrap() {
                            ids.push(self.statement(c, sel).await);
                        }
                        Some(ids)
                    }
                    None => None,
                };
                let mut edits: Vec<(i64, String)> = Vec::new();
                for pair in op.get("edits").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let id = self.statement(c, &pair[0]).await;
                    let value = pair[1].as_str().unwrap().to_owned();
                    match edits.iter_mut().find(|(i, _)| *i == id) {
                        Some(entry) => entry.1 = value,
                        None => edits.push((id, value)),
                    }
                }
                let entity = proposals::accept(c, &pid, ids.as_deref(), &edits, "operator").await?;
                Ok(json!({"entity": entity.id, "schema": entity.schema, "caption": entity.caption}))
            }
            "reject" => {
                let pid = self.proposal(c, &op["proposal"]).await;
                Ok(json!({"rejected": proposals::reject(c, &pid, "operator").await?}))
            }
            "read" => self.read(c, op).await,
            other => panic!("unknown op {other}"),
        }
    }

    async fn write(&mut self, c: &mut PgConnection, op: &Value) -> OpResult {
        let src = op.get("source").cloned().unwrap_or_else(|| json!({"origin": "operator"}));
        let origin = match src["origin"].as_str().unwrap() {
            "operator" => Origin::Operator,
            "adapter" => Origin::Adapter,
            _ => Origin::Ai,
        };
        let actor = src.get("actor").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| {
            if origin == Origin::Operator {
                "operator".to_owned()
            } else {
                format!("adapter:{}", src.get("adapter").and_then(Value::as_str).unwrap_or("None"))
            }
        });
        let source = Source {
            origin,
            actor,
            adapter: src.get("adapter").and_then(s),
            run_id: src.get("run").and_then(Value::as_str).map(|r| run_id(r).to_owned()),
            evidence_sha256: src.get("evidence").and_then(Value::as_str).map(evidence),
            confidence: src.get("confidence").and_then(Value::as_f64).unwrap_or(1.0),
            ai_status: src.get("ai_status").and_then(s),
            ai_meta: src.get("ai_meta").and_then(Value::as_object).cloned(),
        };
        let entity_id = match op.get("entity") {
            Some(r) => Some(self.entity(c, r).await),
            None => None,
        };
        let props = self.props(c, &op["props"]).await;
        let citations: Option<Citations> =
            op.get("citations").map(|v| serde_json::from_value(v.clone()).unwrap());
        let mut invalid: Vec<String> = Vec::new();
        let mut report = |m: String| invalid.push(m);
        let reporting = op.get("on_invalid").and_then(Value::as_bool).unwrap_or(false);
        let written = service::write_entity(
            c,
            case(op),
            op["schema"].as_str().unwrap(),
            &props,
            &source,
            WriteOptions {
                entity_id,
                citations: citations.as_ref(),
                on_invalid: if reporting { Some(&mut report) } else { None },
                resolve: op.get("resolve").and_then(Value::as_bool).unwrap_or(true),
                ..WriteOptions::default()
            },
        )
        .await?;
        if let Some(name) = op.get("save") {
            self.saved.insert(name.as_str().unwrap().to_owned(), written.entity.id.clone());
        }
        let mut out = json!({
            "entity": written.entity.id,
            "schema": written.entity.schema,
            "caption": written.entity.caption,
            "created": written.created,
            "new": written.new_statements,
        });
        if reporting {
            out["invalid"] = json!(invalid);
        }
        Ok(out)
    }

    async fn read(&mut self, c: &mut PgConnection, op: &Value) -> OpResult {
        let case_id = case(op);
        let strings = |key: &str| -> Option<Vec<String>> {
            op.get(key)
                .and_then(Value::as_array)
                .map(|l| l.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
        };
        let limit = |default: u64| op.get("limit").and_then(Value::as_u64).unwrap_or(default);
        let entity_out =
            |e: &heimdall_graph::Entity| json!([e.id, e.schema, e.caption, e.fingerprint, e.merged_into]);
        Ok(match op["what"].as_str().unwrap() {
            "list_entities" => {
                let got = queries::list_entities(
                    c,
                    case_id,
                    strings("schemata").as_deref(),
                    op.get("q").and_then(Value::as_str),
                    usize::try_from(limit(200)).unwrap(),
                )
                .await?;
                Value::Array(got.iter().map(entity_out).collect())
            }
            "count_entities" => json!(queries::count_entities(c, case_id).await?),
            "get_entity" => {
                let id = self.entity(c, &op["entity"]).await;
                entity_out(&queries::get_entity(c, &id).await?)
            }
            "statements_of" => {
                let id = self.entity(c, &op["entity"]).await;
                let retracted = op.get("retracted").and_then(Value::as_bool).unwrap_or(false);
                json!(
                    queries::statements_of(c, &id, retracted)
                        .await?
                        .iter()
                        .map(|st| st.id)
                        .collect::<Vec<_>>()
                )
            }
            "find_by_value" => {
                let in_case = op.get("case").map(|_| case_id);
                let hits = queries::find_by_value(
                    c,
                    op["value"].as_str().unwrap(),
                    in_case,
                    usize::try_from(limit(200)).unwrap(),
                )
                .await?;
                sorted(
                    hits.iter()
                        .map(|h| json!({"entity": h.entity.id, "prop": h.prop, "value": h.value}))
                        .collect(),
                )
            }
            what @ ("neighbourhood" | "case_graph") => {
                let flt =
                    queries::GraphFilter { sources: strings("sources").unwrap_or_default(), since: None };
                let schemata = strings("schemata");
                let limit = i64::try_from(limit(500)).unwrap();
                let hood = if what == "neighbourhood" {
                    let root = self.entity(c, &op["root"]).await;
                    let depth = op.get("depth").and_then(Value::as_i64).unwrap_or(1);
                    queries::neighbourhood(c, case_id, &root, depth, schemata.as_deref(), limit, &flt).await?
                } else {
                    queries::case_graph(c, case_id, schemata.as_deref(), limit, &flt).await?
                };
                let nodes: Vec<Value> = hood.nodes.iter().map(|n| json!([n.entity.id, n.depth])).collect();
                json!({
                    "nodes": nodes,
                    "edges": hood.edges.iter().map(|e| json!([e.id, e.source_id, e.target_id, e.rel_entity_id, e.schema, e.prop, e.directed])).collect::<Vec<_>>(),
                    "truncated": hood.truncated,
                    "sorted": what == "neighbourhood",
                })
            }
            "facets" => {
                let f = queries::facets(c, case_id).await?;
                json!({"schemata": f.schemata, "sources": f.sources, "seen": [f.seen_from.is_some(), f.seen_to.is_some()]})
            }
            "cross_case" => {
                let entity = match op.get("entity") {
                    Some(r) => Some(self.entity(c, r).await),
                    None => None,
                };
                let found = crosscase::cross_case_matches(
                    c,
                    case_id,
                    entity.as_deref(),
                    usize::try_from(limit(500)).unwrap(),
                )
                .await?;
                json!({
                    "items": found.items.iter().map(|m| json!([m.entity.id, m.other.id, m.other.case_id, m.reason])).collect::<Vec<_>>(),
                    "truncated": found.truncated,
                })
            }
            "list_suggestions" => {
                let views =
                    resolution::list_suggestions(c, case_id, usize::try_from(limit(200)).unwrap()).await?;
                json!(
                    views
                        .iter()
                        .map(|v| json!([
                            v.a.id,
                            v.b.id,
                            v.suggestion.reason,
                            f64::from(v.suggestion.score),
                            v.suggestion.status
                        ]))
                        .collect::<Vec<_>>()
                )
            }
            "merges_of" => {
                let id = self.entity(c, &op["entity"]).await;
                let got = resolution::merges_of(c, &id).await?;
                json!(
                    got.iter()
                        .map(|(l, e)| json!([
                            l.id,
                            l.kept_id,
                            l.merged_id,
                            l.actor,
                            l.reason,
                            l.undone_at.is_some(),
                            e.id
                        ]))
                        .collect::<Vec<_>>()
                )
            }
            "list_proposals" => {
                let found =
                    proposals::list_proposals(c, case_id, usize::try_from(limit(500)).unwrap()).await?;
                let ids: BTreeSet<String> = found.iter().map(|p| p.entity.id.clone()).collect();
                let live = proposals::live_entities(c, &ids).await?;
                json!(
                    found
                        .iter()
                        .map(|p| json!({
                            "id": p.id,
                            "run_id": p.run_id,
                            "entity": p.entity.id,
                            "caption": p.preview_caption,
                            "adapter": p.adapter,
                            "statements": p.statements.iter().map(|st| st.id).collect::<Vec<_>>(),
                            "targets": p.targets.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect::<Map<_, _>>(),
                            "live": live.contains(&p.entity.id),
                        }))
                        .collect::<Vec<_>>()
                )
            }
            other => panic!("unknown read {other}"),
        })
    }
}

fn sorted(mut items: Vec<Value>) -> Value {
    items.sort_by_key(|v| v.to_string());
    Value::Array(items)
}

async fn state(c: &mut PgConnection, audit_start: i64) -> Value {
    let entities: Vec<EntityRow> = sqlx::query_as(
        "SELECT id, case_id, schema, base_schema, caption, fingerprint, merged_into FROM graph.entity ORDER BY created_at, id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    let statements = sqlx::query_as::<_, StatementRow>(
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, ai_status, ai_meta, retracted_at IS NOT NULL AS retracted, \
         last_seen > first_seen AS reseen, observed_at = first_seen AS observed FROM graph.statement ORDER BY id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    finish_state(c, entities, statements, audit_start).await
}

#[derive(sqlx::FromRow)]
struct StatementRow {
    id: i64,
    key: String,
    entity_id: String,
    case_id: String,
    prop: String,
    prop_type: String,
    value: String,
    value_norm: Option<String>,
    lang: Option<String>,
    origin: String,
    adapter: Option<String>,
    run_id: Option<String>,
    evidence_sha256: Option<String>,
    confidence: f32,
    ai_status: Option<String>,
    ai_meta: Option<Value>,
    retracted: bool,
    reseen: bool,
    observed: bool,
}

type EntityRow = (String, String, String, String, String, Option<String>, Option<String>);

async fn finish_state(
    c: &mut PgConnection,
    entities: Vec<EntityRow>,
    statements: Vec<StatementRow>,
    audit_start: i64,
) -> Value {
    let edges: Vec<(i64, String, String, String, Option<String>, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed FROM graph.edge ORDER BY id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    let logs: Vec<(String, String, String, String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, kept_id, merged_id, actor, reason, suggestion_id, undone_at IS NOT NULL FROM graph.merge_log ORDER BY ts, id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    let suggestions: Vec<(String, String, String, String, f32, String, time::OffsetDateTime)> = sqlx::query_as(
        "SELECT id, entity_a, entity_b, reason, score, status, created_at FROM graph.merge_suggestion ORDER BY created_at, id",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    let audit: Vec<(String, String, Option<String>, Option<String>, Option<String>, Value)> = sqlx::query_as(
        "SELECT actor, action, case_id, subject_type, subject_id, details FROM core.audit_log WHERE id > $1 ORDER BY id",
    )
    .bind(audit_start)
    .fetch_all(&mut *c)
    .await
    .unwrap();
    json!({
        "entities": entities.iter().map(|e| json!([e.0, e.1, e.2, e.3, e.4, e.5, e.6])).collect::<Vec<_>>(),
        "statements": statements.iter().map(|st| {
            let key = if (st.entity_id.contains("hd-u-") || st.value.contains("hd-u-"))
                && st.key == service::key_of(&st.entity_id, &st.prop, &st.value, &st.origin, st.adapter.as_deref(), st.evidence_sha256.as_deref(), st.run_id.as_deref())
            {
                "key_of".to_owned()
            } else {
                st.key.clone()
            };
            json!([st.id, key, st.entity_id, st.case_id, st.prop, st.prop_type, st.value, st.value_norm, st.lang,
                   st.origin, st.adapter, st.run_id, st.evidence_sha256, f64::from(st.confidence), st.ai_status,
                   st.ai_meta, st.retracted, st.reseen, st.observed])
        }).collect::<Vec<_>>(),
        "edges": edges.iter().map(|e| json!([e.0, e.1, e.2, e.3, e.4, e.5, e.6, e.7])).collect::<Vec<_>>(),
        "merge_log": logs.iter().map(|l| json!([l.0, l.1, l.2, l.3, l.4, l.5, l.6])).collect::<Vec<_>>(),
        "suggestions": suggestions.iter().map(|g| json!([g.0, g.1, g.2, g.3, f64::from(g.4), g.5, g.6.unix_timestamp_nanos().to_string()])).collect::<Vec<_>>(),
        "audit": audit.iter().map(|a| json!({"actor": a.0, "action": a.1, "case_id": a.2, "subject_type": a.3, "subject_id": a.4, "details": a.5})).collect::<Vec<_>>(),
    })
}

/// The masking of `graph_fixtures.py`: random ids become `U`, `M` and `S` tokens in creation order.
fn mask(results: Vec<Value>, mut state: Value) -> (Vec<Value>, Value) {
    let ulid = Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let mut tokens: HashMap<String, String> = HashMap::new();
    let count = |tokens: &mut HashMap<String, String>, key: String, prefix: char| {
        if !tokens.contains_key(&key) {
            let n = tokens.values().filter(|t| t.starts_with(prefix)).count() + 1;
            tokens.insert(key, format!("{prefix}{n}"));
        }
    };
    for row in state["entities"].as_array().unwrap() {
        if let Some(rest) = row[0].as_str().unwrap().strip_prefix("hd-u-") {
            count(&mut tokens, rest.to_owned(), 'U');
        }
    }
    for row in state["merge_log"].as_array().unwrap() {
        count(&mut tokens, row[0].as_str().unwrap().to_owned(), 'M');
    }
    let sub = |tokens: &HashMap<String, String>, v: &Value| -> Value { substitute(&ulid, tokens, v) };
    let mut order: Vec<Value> = state["suggestions"].as_array().unwrap().clone();
    order.sort_by_key(|g| {
        (
            g[6].as_str().unwrap().parse::<i128>().unwrap(),
            sub(&tokens, &g[1]).as_str().unwrap().to_owned(),
            sub(&tokens, &g[2]).as_str().unwrap().to_owned(),
        )
    });
    for row in &order {
        count(&mut tokens, row[0].as_str().unwrap().to_owned(), 'S');
    }
    let trimmed: Vec<Value> = state["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| Value::Array(g.as_array().unwrap()[..6].to_vec()))
        .collect();
    state["suggestions"] = Value::Array(trimmed);
    let mut masked = sub(&tokens, &state);
    masked["suggestions"] = sorted(masked["suggestions"].as_array().unwrap().clone());
    (results.iter().map(|r| sub(&tokens, r)).collect(), masked)
}

fn substitute(ulid: &Regex, tokens: &HashMap<String, String>, value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(
            ulid.replace_all(text, |m: &regex::Captures<'_>| {
                let id = &m[0];
                if FIXED.contains(&id) {
                    id.to_owned()
                } else {
                    tokens.get(id).cloned().unwrap_or_else(|| "?ULID".to_owned())
                }
            })
            .into_owned(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| substitute(ulid, tokens, v)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        substitute(ulid, tokens, &Value::String(k.clone())).as_str().unwrap().to_owned(),
                        substitute(ulid, tokens, v),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// What the Python generator sorted (a neighbourhood's nodes by depth and masked id), done here
/// after masking too; answers Python sorted by their JSON text are compared as sets.
fn normalise(value: &Value) -> Value {
    match value {
        Value::Object(map) if map.contains_key("nodes") && map.contains_key("truncated") => {
            let mut out = map.clone();
            if out.remove("sorted").and_then(|v| v.as_bool()).unwrap_or(false) {
                let mut nodes = map["nodes"].as_array().unwrap().clone();
                nodes.sort_by(|a, b| (a[1].as_i64(), a[0].as_str()).cmp(&(b[1].as_i64(), b[0].as_str())));
                out.insert("nodes".to_owned(), Value::Array(nodes));
            }
            Value::Object(out)
        }
        Value::Array(items) if items.iter().all(|i| i.get("prop").is_some() && i.get("entity").is_some()) => {
            sorted(items.clone())
        }
        other => other.clone(),
    }
}

fn by_score(value: &Value) -> Value {
    let Some(items) = value.as_array() else { return value.clone() };
    let mut items = items.clone();
    items.sort_by(|a, b| {
        b[3].as_f64().partial_cmp(&a[3].as_f64()).unwrap().then_with(|| a.to_string().cmp(&b.to_string()))
    });
    Value::Array(items)
}

#[tokio::test]
async fn scenarios_match_python() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let owner = test_db.owner();
    let scenarios = fixture("scenarios.json");
    let only = std::env::var("GRAPH_PARITY_ONLY").ok();
    let mut failures = Vec::new();
    for scenario in scenarios.as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        if only.as_deref().is_some_and(|o| o != name) {
            continue;
        }
        {
            let mut c = owner.acquire().await.unwrap();
            sqlx::query(
                "TRUNCATE graph.merge_log, graph.merge_suggestion, graph.edge, graph.statement, graph.entity, \
                 evidence.item, jobs.adapter_run, jobs.job, core.case RESTART IDENTITY CASCADE",
            )
            .execute(&mut *c)
            .await
            .unwrap();
            for sql in SETUP {
                sqlx::query(sql).execute(&mut *c).await.unwrap();
            }
        }
        let audit_start: i64 = {
            let mut c = db.acquire().await.unwrap();
            sqlx::query_scalar("SELECT coalesce(max(id), 0) FROM core.audit_log")
                .fetch_one(&mut *c)
                .await
                .unwrap()
        };
        let mut runner = Runner { saved: HashMap::new() };
        let mut results = Vec::new();
        for op in scenario["ops"].as_array().unwrap() {
            results.push(runner.run(&db, op).await);
        }
        let mut c = db.acquire().await.unwrap();
        let (results, state) = mask(results, state(&mut c, audit_start).await);
        for (i, (got, want)) in results.iter().zip(scenario["results"].as_array().unwrap()).enumerate() {
            let (got, want) = if scenario["ops"][i]["what"] == "list_suggestions" {
                // Suggestions one write made tie on score and time; Python then orders by random id.
                (by_score(got), by_score(want))
            } else {
                (normalise(got), normalise(want))
            };
            if got != want {
                failures.push(format!(
                    "{name} op {i} {}:\n  rust:   {}\n  python: {}",
                    scenario["ops"][i], got, want
                ));
                break;
            }
        }
        let mut state = state;
        state["suggestions"] = sorted(state["suggestions"].as_array().unwrap().clone());
        let mut want_state = scenario["state"].clone();
        want_state["suggestions"] = sorted(want_state["suggestions"].as_array().unwrap().clone());
        for key in ["entities", "statements", "edges", "merge_log", "suggestions", "audit"] {
            if state[key] != want_state[key] {
                let (g, w) = (state[key].as_array().unwrap(), want_state[key].as_array().unwrap());
                let at = g.iter().zip(w).position(|(a, b)| a != b).unwrap_or(g.len().min(w.len()));
                failures.push(format!(
                    "{name} state {key} (rust {} rows, python {}), first difference at {at}:\n  rust:   {}\n  python: {}",
                    g.len(),
                    w.len(),
                    g.get(at).map_or("-".to_owned(), Value::to_string),
                    w.get(at).map_or("-".to_owned(), Value::to_string)
                ));
            }
        }
    }
    test_db.drop().await;
    assert!(failures.is_empty(), "{} differences:\n{}", failures.len(), failures.join("\n"));
}

/// A whole number beyond 64 bits (or text of one) somewhere in a value pydantic read.
fn has_big_int(value: &Value) -> bool {
    match value {
        Value::Number(n) => {
            (n.is_u64() && n.as_i64().is_none())
                || n.as_f64().is_some_and(|f| n.is_f64() && f.fract() == 0.0 && f.abs() >= 9.2e18)
        }
        Value::String(s) => {
            use heimdall_http::params::{PyInt, parse_int};
            matches!(parse_int(s), Some(PyInt::TooLarge | PyInt::TooSmall))
        }
        Value::Array(items) => items.iter().any(has_big_int),
        Value::Object(map) => map.values().any(has_big_int),
        _ => false,
    }
}

#[test]
fn route_inputs_match_python() {
    use heimdall_graph::routes::input::{self, AcceptIn, Body, EntityIn, EntityPatch, MergeIn, SplitIn};
    use heimdall_graph::routes::output::pydantic_float;
    use heimdall_http::Validator;

    let fixture = fixture("inputs.json");
    let pairs = |p: &[(String, Vec<String>)]| json!(p.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>());
    let mut checked = 0;
    for case in fixture["bodies"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let body = Body::json(text).unwrap();
        let mut v = Validator::new();
        let read = match case["model"].as_str().unwrap() {
            "EntityIn" => EntityIn::read(&mut v, &body).map(|m| json!({"schema": m.schema, "properties": pairs(&m.properties)})),
            "EntityPatch" => EntityPatch::read(&mut v, &body).map(|m| json!({"add": pairs(&m.add), "retract": m.retract})),
            "MergeIn" => MergeIn::read(&mut v, &body).map(|m| json!({"keep": m.keep, "merge": m.merge})),
            "SplitIn" => SplitIn::read(&mut v, &body).map(|m| json!({"statement_ids": m.statement_ids})),
            "AcceptIn" => AcceptIn::read(&mut v, &body).map(|m| {
                json!({"statement_ids": m.statement_ids, "edits": m.edits.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>()})
            }),
            other => panic!("model {other}"),
        };
        let errors: Vec<Value> = v.errors().iter().map(|e| json!([e.loc, e.msg])).collect();
        match (&case.get("ok"), read) {
            // Python's integers have no size; a statement id beyond 64 bits is refused here (README).
            (Some(ok), None)
                if has_big_int(ok) || has_big_int(&serde_json::from_str::<Value>(text).unwrap()) => {}
            (Some(ok), Some(got)) => assert_eq!(&got, *ok, "{text}"),
            (Some(ok), None) => panic!("{text}: Python read {ok}, Rust refused with {errors:?}"),
            (None, got) => {
                assert!(got.is_none(), "{text}: Python refused, Rust read {got:?}");
                if has_big_int(&serde_json::from_str::<Value>(text).unwrap()) {
                    // Python's errors, and the big number refused besides.
                    let expected = case["errors"].as_array().unwrap();
                    assert!(expected.iter().all(|e| errors.contains(e)), "{text}: {errors:?}");
                } else {
                    assert_eq!(Value::Array(errors), case["errors"], "{text}");
                }
            }
        }
        checked += 1;
    }
    assert!(checked > 400);
    for case in fixture["times"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        match (input::datetime(text), case.get("error")) {
            (Err(msg), Some(expected)) => assert_eq!(msg, expected.as_str().unwrap(), "{text}"),
            (Ok(at), None) => {
                // Python's ISO form of the instant: `+00:00` for UTC, the offset otherwise, none when naive.
                let shown = case["utc"].as_str().unwrap();
                let parsed = time::OffsetDateTime::parse(
                    &if case["aware"] == json!(true) { shown.to_owned() } else { format!("{shown}+00:00") },
                    &time::format_description::well_known::Iso8601::DEFAULT,
                )
                .unwrap();
                assert_eq!(at, parsed, "{text}");
            }
            (got, expected) => panic!("{text}: Python {expected:?}, Rust {got:?}"),
        }
    }
    for pair in fixture["floats"].as_array().unwrap() {
        assert_eq!(pydantic_float(pair[0].as_f64().unwrap()), pair[1].as_str().unwrap());
    }
}
