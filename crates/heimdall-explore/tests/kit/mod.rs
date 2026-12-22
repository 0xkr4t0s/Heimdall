//! A graph to ask about, written through the graph's own services, and the routes to ask with.
//! Every request that is taken and every answer is held to the crate's OpenAPI part.
#![allow(clippy::unwrap_used, dead_code)]

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::{Request, header};
use heimdall_ftm::Props;
use heimdall_graph::resolution;
use heimdall_graph::service::{Origin, Source, WriteOptions, write_entity};
use heimdall_store::Database;
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

pub struct Kit {
    pub db: Database,
}

/// A tool's word for something.
pub fn tool(name: &str) -> Source {
    Source {
        origin: Origin::Adapter,
        actor: format!("adapter:{name}"),
        adapter: Some(name.to_owned()),
        ..Source::operator()
    }
}

/// A model's, with where it stands: `proposed`, `accepted` or `rejected`.
pub fn model_says(status: &str) -> Source {
    Source { origin: Origin::Ai, ai_status: Some(status.to_owned()), confidence: 0.7, ..tool("ai_extract") }
}

impl Kit {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub async fn sql(&self, sql: &'static str, args: &[&str]) {
        let mut query = sqlx::query(sql);
        for arg in args {
            query = query.bind((*arg).to_owned());
        }
        query.execute(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    pub async fn case(&self, id: &str, title: &str) {
        self.sql(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#, &[id, title]).await;
    }

    pub async fn evidence(&self, sha256: &str, case: &str) {
        self.sql(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin)
             VALUES ($1, $2, 1, 'image/webp', 'a.webp', now(), 'upload')",
            &[sha256, case],
        )
        .await;
    }

    /// Writes an entity, or more of `into`, without looking for others like it.
    pub async fn say(
        &self,
        into: Option<&str>,
        case: &str,
        schema: &str,
        props: Value,
        by: &Source,
    ) -> String {
        let mut wanted = Props::new();
        for (name, value) in props.as_object().unwrap() {
            wanted.set_json(name.clone(), value);
        }
        let opts =
            WriteOptions { entity_id: into.map(str::to_owned), resolve: false, ..WriteOptions::default() };
        let mut tx = self.db.begin().await.unwrap();
        let written = write_entity(&mut tx, case, schema, &wanted, by, opts).await;
        let id = written.unwrap_or_else(|e| panic!("{schema} {props}: {e}")).entity.id;
        tx.commit().await.unwrap();
        id
    }

    pub async fn put(&self, case: &str, schema: &str, props: Value) -> String {
        self.say(None, case, schema, props, &tool("ti_test")).await
    }

    /// Merges `merged` into `kept`; the merge's id.
    pub async fn merge(&self, kept: &str, merged: &str) -> String {
        let mut tx = self.db.begin().await.unwrap();
        let done = resolution::merge(&mut tx, kept, merged, "operator", "the same", None).await.unwrap();
        tx.commit().await.unwrap();
        done.log.id
    }

    pub async fn undo(&self, merge: &str) {
        let mut tx = self.db.begin().await.unwrap();
        resolution::undo_merge(&mut tx, merge, "operator").await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Asks a route; a request it takes and its answer are as documented.
    pub async fn call(&self, method: &str, uri: &str, body: Option<&Value>) -> (u16, Value) {
        let app: Router =
            Router::new().nest("/api", heimdall_explore::router()).with_state(State(self.db.clone()));
        let request =
            Request::builder().method(method).uri(uri).header(header::CONTENT_TYPE, "application/json");
        let sent = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = app.oneshot(request.body(sent).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let answer: Value =
            if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };

        let document = heimdall_explore::routes::openapi();
        let path = uri.split('?').next().unwrap();
        let path = match path.split('/').collect::<Vec<_>>().as_slice() {
            ["", "api", "sets", _] => "/api/sets/{set_id}",
            ["", "api", "same-as", _] => "/api/same-as/{word_id}",
            ["", "api", "entities", _, "across"] => "/api/entities/{entity_id}/across",
            _ => path,
        };
        let operation = &document["paths"][path][method.to_lowercase()];
        let documented = &operation["responses"][status.to_string()];
        assert!(documented.is_object(), "{method} {uri} gives {status}, which isn't documented: {answer}");
        if status < 300 {
            if let Some(body) = body {
                let schema = &operation["requestBody"]["content"]["application/json"]["schema"];
                held(&document, schema, body, "request").unwrap();
            }
            match documented.pointer("/content/application~1json/schema") {
                Some(schema) => held(&document, schema, &answer, "answer").unwrap(),
                None => assert!(answer.is_null(), "{answer}"),
            }
        }
        (status, answer)
    }

    /// A search that works.
    pub async fn explore(&self, body: Value) -> Value {
        let (status, answer) = self.call("POST", "/api/explore", Some(&body)).await;
        assert_eq!(status, 200, "{body}: {answer}");
        answer
    }

    /// The captions of what passes all of `tests`, in their order.
    pub async fn find(&self, tests: Value) -> Vec<String> {
        self.found(json!({"find": {"where": tests}})).await
    }

    /// The captions of a set, in their order.
    pub async fn found(&self, set: Value) -> Vec<String> {
        let sort = json!([{"by": {"field": "caption"}}]);
        let answer = self.explore(json!({"set": set, "sort": sort, "limit": 500})).await;
        let items = answer["items"].as_array().unwrap();
        assert_eq!(answer["total"], items.len());
        items.iter().map(|item| item["caption"].as_str().unwrap().to_owned()).collect()
    }

    /// The ids of a set, newest change first.
    pub async fn ids(&self, set: Value) -> Vec<String> {
        let answer = self.explore(json!({"set": set, "limit": 500})).await;
        let items = answer["items"].as_array().unwrap();
        items.iter().map(|item| item["id"].as_str().unwrap().to_owned()).collect()
    }

    pub async fn counts(&self, set: Value, by: Value) -> Value {
        let body = json!({"set": set, "by": by});
        let (status, answer) = self.call("POST", "/api/explore/counts", Some(&body)).await;
        assert_eq!(status, 200, "{body}: {answer}");
        answer
    }

    /// The errors of a request that is refused, as `place: message`.
    pub async fn refused(&self, method: &str, uri: &str, body: Value) -> Vec<String> {
        let (status, answer) = self.call(method, uri, Some(&body)).await;
        assert_eq!(status, 422, "{body}: {answer}");
        let errors = answer["errors"].as_array().or_else(|| answer["detail"].as_array());
        let errors = errors.unwrap_or_else(|| panic!("{answer}"));
        let place = |loc: &Value| {
            let parts = loc.as_array().unwrap().iter().skip(1);
            parts
                .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(".")
        };
        errors.iter().map(|e| format!("{}: {}", place(&e["loc"]), e["msg"].as_str().unwrap())).collect()
    }

    pub async fn wrong_test(&self, test: Value) -> Vec<String> {
        self.refused("POST", "/api/explore", json!({"set": {"find": {"where": [test]}}})).await
    }

    pub async fn save(&self, body: Value) -> Value {
        let (status, answer) = self.call("POST", "/api/sets", Some(&body)).await;
        assert_eq!(status, 201, "{body}: {answer}");
        answer
    }
}

/// Whether `value` is as a schema of the document says: every required key, no key it doesn't
/// name, and the types and enums it uses.
fn held(document: &Value, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return held(document, &document["components"]["schemas"][name], value, at);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(options) = schema[key].as_array() {
            let tried: Vec<_> = options.iter().map(|option| held(document, option, value, at)).collect();
            if tried.iter().any(Result::is_ok) {
                return Ok(());
            }
            return Err(tried.into_iter().filter_map(Result::err).collect::<Vec<_>>().join("; "));
        }
    }
    let wrong = || Err(format!("{at}: {value} isn't {schema}"));
    if schema["enum"].as_array().is_some_and(|values| !values.contains(value)) {
        return wrong();
    }
    let fits = match schema["type"].as_str() {
        Some("null") => value.is_null(),
        Some("integer") => value.is_i64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("array") => {
            let Some(list) = value.as_array() else { return wrong() };
            for (n, v) in list.iter().enumerate() {
                held(document, &schema["items"], v, &format!("{at}[{n}]"))?;
            }
            true
        }
        Some("object") => {
            let Some(map) = value.as_object() else { return wrong() };
            for name in schema["required"].as_array().into_iter().flatten() {
                if !map.contains_key(name.as_str().unwrap()) {
                    return Err(format!("{at}: no {name}"));
                }
            }
            for (name, v) in map {
                let field = schema["properties"].get(name).or_else(|| schema.get("additionalProperties"));
                let Some(field) = field.filter(|field| field.is_object()) else {
                    return Err(format!("{at}: {name} is not documented"));
                };
                held(document, field, v, &format!("{at}.{name}"))?;
            }
            true
        }
        _ => return Err(format!("{at}: a schema without a type: {schema}")),
    };
    if fits { Ok(()) } else { wrong() }
}
