//! Cases to ask about, a model that follows a script, and the routes. Every request that is taken and
//! every answer is held to the crate's OpenAPI part.
#![allow(clippy::unwrap_used, dead_code)]

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::FromRef;
use axum::http::{Request, header};
use heimdall_ai::provider::LlmProvider;
use heimdall_ai::testing::{FakeProvider, ScriptedTurn, fixed_providers};
use heimdall_ask::{Desk, Pace};
use heimdall_core::Settings;
use heimdall_ftm::Props;
use heimdall_graph::service::{Origin, Source, WriteOptions, write_entity};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use serde_json::{Value, json};
use tokio::sync::watch;
use tower::ServiceExt;

#[derive(Clone)]
struct State(Database);

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.0.clone()
    }
}

pub const PACE: Pace = Pace {
    poll: Duration::from_millis(20),
    beat: Duration::from_millis(20),
    retry: Duration::from_millis(5),
};

pub struct Kit {
    pub db: Database,
    pub settings: Settings,
}

pub fn sha(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// How the model is told of [`sha`]`(n)`.
pub fn label(n: u8) -> String {
    format!("P-{}", format!("{n:02x}").repeat(4))
}

/// A turn that calls one tool.
pub fn calls(tool: &str, input: Value) -> ScriptedTurn {
    ScriptedTurn::calls([(tool, input)])
}

/// A query as the model writes it: JSON in a text.
pub fn query(query: Value) -> Value {
    json!({"query": query.to_string()})
}

/// Everything of a type.
pub fn all(schema: &str) -> Value {
    json!({"set": {"find": {"where": [{"type": {"is": [schema]}}]}}})
}

pub fn answers(status: &str, sentences: &[(&str, &[&str])], missing: &str) -> ScriptedTurn {
    let sentences: Vec<Value> =
        sentences.iter().map(|(text, cites)| json!({"text": text, "cites": cites})).collect();
    calls("answer", json!({"status": status, "sentences": sentences, "missing": missing}))
}

impl Kit {
    /// Port (c1) and Rooftop (c2) are open to hosted models, Private (c3) is only for the local one.
    pub async fn new(db: &TestDatabase) -> Self {
        let kit = Self { db: db.runtime(), settings: Settings::default() };
        for (id, title, policy) in
            [("c1", "Port", "hosted"), ("c2", "Rooftop", "hosted"), ("c3", "Private", "local_only")]
        {
            kit.sql(
                r#"INSERT INTO core."case" (id, title, llm_policy) VALUES ($1, $2, $3)"#,
                &[id, title, policy],
            )
            .await;
        }
        kit
    }

    pub async fn sql(&self, sql: &'static str, args: &[&str]) {
        let mut query = sqlx::query(sql);
        for arg in args {
            query = query.bind((*arg).to_owned());
        }
        query.execute(self.db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    pub async fn number(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(self.db.pool()).await.unwrap()
    }

    pub async fn policy(&self, case: &str, policy: &str) {
        self.sql(r#"UPDATE core."case" SET llm_policy = $2 WHERE id = $1"#, &[case, policy]).await;
    }

    pub async fn put(&self, case: &str, schema: &str, props: Value) -> String {
        let mut wanted = Props::new();
        for (name, value) in props.as_object().unwrap() {
            wanted.set_json(name.clone(), value);
        }
        let by = Source {
            origin: Origin::Adapter,
            actor: "adapter:ti_test".to_owned(),
            adapter: Some("ti_test".to_owned()),
            ..Source::operator()
        };
        let opts = WriteOptions { resolve: false, ..WriteOptions::default() };
        let mut tx = self.db.begin().await.unwrap();
        let id = write_entity(&mut tx, case, schema, &wanted, &by, opts).await.unwrap().entity.id;
        tx.commit().await.unwrap();
        id
    }

    /// A saved page with this text.
    pub async fn file(&self, case: &str, n: u8, text: &str) {
        self.sql(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin, text_content)
             VALUES ($1, $2, 1, 'text/html', 'page.html', now(), 'upload', $3)",
            &[&sha(n), case, text],
        )
        .await;
    }

    pub fn desk(&self, model: &Arc<FakeProvider>) -> Desk {
        let model: Arc<dyn LlmProvider> = model.clone();
        let make = move || {
            let providers = fixed_providers(Some(model.clone()), None);
            Box::pin(async move { Ok(providers) }) as _
        };
        Desk::new(self.db.clone(), Arc::new(self.settings.clone()), Arc::new(make), PACE)
    }

    /// Answers what waits with this script; the model as it was left.
    pub async fn work(&self, turns: impl IntoIterator<Item = ScriptedTurn>) -> Arc<FakeProvider> {
        let model = Arc::new(FakeProvider::conversing(turns));
        self.work_with(&model).await;
        model
    }

    pub async fn work_with(&self, model: &Arc<FakeProvider>) {
        let (_go, stop) = watch::channel(false);
        assert!(self.desk(model).next(&stop).await.unwrap(), "no question waits");
    }

    /// Asks of these cases, or of all; the question's id.
    pub async fn ask(&self, question: &str, cases: Value) -> String {
        self.made("/api/questions", json!({"question": question, "case_ids": cases})).await
    }

    pub async fn made(&self, uri: &str, body: Value) -> String {
        let (status, answer) = self.call("POST", uri, Some(&body)).await;
        assert_eq!(status, 201, "{uri} {body}: {answer}");
        answer["id"].as_str().unwrap().to_owned()
    }

    pub async fn question(&self, id: &str) -> Value {
        let (status, answer) = self.call("GET", &format!("/api/questions/{id}"), None).await;
        assert_eq!(status, 200, "{answer}");
        answer
    }

    /// The question's status and why it failed.
    pub async fn ended(&self, id: &str) -> (String, String) {
        let question = self.question(id).await;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        (text(&question["status"]), text(&question["error_class"]))
    }

    pub async fn call(&self, method: &str, uri: &str, body: Option<&Value>) -> (u16, Value) {
        let app: Router =
            Router::new().nest("/api", heimdall_ask::router::<State>()).with_state(State(self.db.clone()));
        let mut request = Request::builder().method(method).uri(uri);
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        let request = request.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let response = app.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let document = heimdall_ask::routes::openapi();
        let parts: Vec<&str> = uri.split('?').next().unwrap().split('/').collect();
        let path = match parts.as_slice() {
            ["", "api", "questions"] => "/api/questions".to_owned(),
            ["", "api", "questions", _] => "/api/questions/{question_id}".to_owned(),
            ["", "api", "questions", _, "steps", _] => "/api/questions/{question_id}/steps/{seq}".to_owned(),
            ["", "api", "questions", _, what] => format!("/api/questions/{{question_id}}/{what}"),
            _ => panic!("{uri}"),
        };
        let operation = &document["paths"][&path][method.to_lowercase()];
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
}

/// What the model was told last, as text.
pub fn told(model: &FakeProvider) -> String {
    let conversations = model.conversations();
    let last = conversations.last().expect("the model was asked");
    last.messages().last().unwrap().blocks().iter().map(|b| b.as_str()).collect::<Vec<_>>().join("\n")
}

/// Everything the model was ever sent.
pub fn sent(model: &FakeProvider) -> String {
    let conversations =
        model.conversations().iter().map(|c| serde_json::to_string(c).unwrap()).collect::<String>();
    let prompts: String = model.prompts().iter().map(|p| format!("{}\n{}", p.system, p.user)).collect();
    conversations + &prompts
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
    if schema.get("const").is_some_and(|only| only != value) {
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
            if schema["additionalProperties"] == true {
                return Ok(());
            }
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
