//! The recipe routes (docs/07 §2, §3), every answer held to the crate's part of the API document.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use common::*;
use heimdall_adapter_sdk::DynAdapter;
use heimdall_jobs::JobsState;
use heimdall_recipes::{RECIPES, RecipesState};
use heimdall_store::sqlx;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use tower::ServiceExt;

fn app(env: &Env) -> Router {
    let d = &env.deps;
    let jobs = JobsState {
        db: d.db.clone(),
        redis: d.redis.clone(),
        pubsub: redis::Client::open("redis://127.0.0.1:1/0").unwrap(), // no event stream here
        enqueuer: d.enqueuer.clone(),
        registry: d.registry.clone(),
        settings: d.settings.clone(),
        store: d.store.clone(),
        agent: d.agent.clone(),
    };
    let routes = heimdall_recipes::router::<()>(RecipesState::new(&jobs)).merge(heimdall_jobs::router(jobs));
    Router::new().nest("/api", routes)
}

async fn call(env: &Env, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
    let response = app(env).oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Holds an answer to a schema of the document: its required keys, no undocumented ones, and enums.
fn fits(schema: &Value, value: &Value, at: &str) {
    let document = heimdall_recipes::openapi();
    if let Some(name) = schema["$ref"].as_str() {
        return fits(&document["components"]["schemas"][name.rsplit('/').next().unwrap()], value, at);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let schema = any.iter().find(|s| (s["type"] == "null") == value.is_null());
        return fits(schema.unwrap_or_else(|| panic!("{at}: {value}")), value, at);
    }
    if let Some(values) = schema["enum"].as_array() {
        assert!(values.contains(value), "{at}: {value}");
    }
    match schema["type"].as_str().unwrap() {
        "null" => assert!(value.is_null(), "{at}"),
        "string" => assert!(value.is_string(), "{at}: {value}"),
        "integer" => assert!(value.is_u64(), "{at}: {value}"),
        "boolean" => assert!(value.is_boolean(), "{at}: {value}"),
        "array" => {
            for (i, item) in value.as_array().unwrap().iter().enumerate() {
                fits(&schema["items"], item, &format!("{at}[{i}]"));
            }
        }
        "object" if schema["additionalProperties"] == true => assert!(value.is_object(), "{at}"),
        "object" => {
            for key in schema["required"].as_array().unwrap() {
                assert!(value.get(key.as_str().unwrap()).is_some(), "{at}: no {key}");
            }
            for (key, v) in value.as_object().unwrap() {
                let field =
                    schema["properties"].get(key).unwrap_or_else(|| panic!("{at}: {key} is undocumented"));
                fits(field, v, &format!("{at}.{key}"));
            }
        }
        other => panic!("{at}: a {other}"),
    }
}

fn documented(path: &str, method: &str, status: &str) -> Value {
    heimdall_recipes::openapi()["paths"][path][method]["responses"][status]["content"]["application/json"]["schema"]
        .clone()
}

fn tools() -> Vec<Arc<dyn DynAdapter>> {
    vec![
        stand_in(USERNAME, |_| Does::default()),
        stand_in(INGEST, |_| Does {
            saves: vec![b"video".to_vec()],
            ..Does::find("MediaItem", json!({"media_sha256": hash(b"video"), "kind": "video"}))
        }),
        stand_in(KEYFRAMES, |_| Does {
            saves: vec![picture(1)],
            ..Does::find("Keyframe", json!({"sha256": hash(&picture(1)), "timestamp_s": 1.0}))
        }),
        stand_in(&manifest("revimg_one", "Image = \"image_sha256\""), |_| Does::default()),
    ]
}

#[tokio::test]
async fn core013_recipes_are_listed_with_their_form_and_why_one_is_off() {
    let Some(env) = env(tools(), None).await else { return };
    let (status, listed) = call(&env, "GET", "/api/recipes", None).await;
    assert_eq!(status, 200);
    fits(&documented("/api/recipes", "get", "200"), &listed, "recipes");
    let of = |name: &str| listed.as_array().unwrap().iter().find(|r| r["name"] == name).unwrap().clone();
    assert_eq!(of("username_sweep")["enabled"], true);
    assert_eq!(of("new_video")["steps"].as_array().unwrap().len(), 5);
    let domain = of("domain_pivot");
    assert_eq!(domain["enabled"], false);
    assert_eq!(
        domain["off_reason"],
        "ti_dns is not installed; ti_rdap is not installed; ti_crtsh is not installed"
    );
    env.db.drop().await;
}

/// The form and the check are written apart; they must name the same fields and defaults.
#[test]
fn core013_a_recipes_form_and_its_check_agree() {
    let examples = [
        ("domain_pivot", json!({"domain": "example.com"})),
        ("new_video", json!({"url": "https://example.com/v"})),
        ("site_watch", json!({"bbox": [13.0, 52.0, 13.1, 52.1], "taken_at": "2026-11-14T10:20:21Z"})),
        ("username_sweep", json!({"username": "ada"})),
    ];
    assert_eq!(RECIPES.map(|r| r.name()), examples.each_ref().map(|(name, _)| *name));
    for (name, input) in examples {
        let recipe = heimdall_recipes::recipe(name).unwrap();
        let input = input.as_object().unwrap().clone();
        let checked = recipe.check(&input).unwrap();
        let schema = recipe.input_schema();
        let properties = schema["properties"].as_object().unwrap();
        let keys = |m: &Map<String, Value>| {
            let mut keys: Vec<String> = m.keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(properties), keys(&checked), "{name}");
        for (field, property) in properties.iter().filter(|(field, _)| !input.contains_key(*field)) {
            assert_eq!(property["default"], checked[field], "{name}.{field}");
            for (bound, outside) in [("minimum", -1), ("maximum", 1)] {
                let Some(limit) = property[bound].as_i64() else { continue };
                let with = |n: i64| {
                    let mut input = input.clone();
                    input.insert(field.clone(), json!(n));
                    recipe.check(&input)
                };
                assert!(with(limit).is_ok(), "{name}.{field} = {limit}");
                assert!(with(limit + outside).is_err(), "{name}.{field} = {}", limit + outside);
            }
        }
        let mut unknown = input.clone();
        unknown.insert("no_such_field".to_owned(), json!(1));
        assert!(recipe.check(&unknown).is_err(), "{name}");
        // Everything a step can use is among the tools it lists.
        assert!(recipe.first_tools().iter().all(|t| recipe.tools().contains(t)), "{name}");
        assert!(recipe.adjustable().iter().all(|f| properties.contains_key(*f)), "{name}");
        assert!(recipe.starts_from().iter().all(|(_, f)| properties.contains_key(*f)), "{name}");
    }
    let video = heimdall_recipes::recipe("new_video").unwrap();
    let errors = |input: Value| video.check(input.as_object().unwrap()).unwrap_err();
    assert_eq!(errors(json!({})).len(), 1);
    assert_eq!(errors(json!({"url": "", "evidence_sha256": ""})).len(), 1);
    assert_eq!(errors(json!({"url": "https://a.example", "evidence_sha256": "a".repeat(64)})).len(), 1);
}

#[tokio::test]
async fn core013_a_recipe_is_started_followed_and_answered() {
    let Some(env) = env(tools(), None).await else { return };
    let start = format!("/api/cases/{CASE}/recipes");
    let body = json!({"recipe": "new_video", "input": {"url": "https://example.com/v"}});
    let (status, accepted) = call(&env, "POST", &start, Some(body)).await;
    assert_eq!(status, 202, "{accepted}");
    let job = accepted["job_id"].as_str().unwrap().to_owned();
    env.work().await;

    let run = format!("/api/jobs/{job}/recipe");
    let (status, state) = call(&env, "GET", &run, None).await;
    assert_eq!(status, 200);
    fits(&documented("/api/jobs/{job_id}/recipe", "get", "200"), &state, "run");
    assert_eq!((&state["phase"], &state["job_status"]), (&json!("waiting"), &json!("running")));
    assert_eq!(state["question"]["options"][0]["value"], hash(&picture(1)));

    // A job list carries the same without the options.
    let (_, listed) = call(&env, "GET", &format!("/api/cases/{CASE}/jobs"), None).await;
    let brief = &listed["items"][0]["recipe_run"];
    fits(&json!({"$ref": "#/components/schemas/RecipeBrief"}), brief, "recipe_run");
    assert_eq!(brief["question"]["max"], 50);

    let (status, problem) = call(&env, "POST", &format!("{run}/answer"), Some(json!({"chosen": []}))).await;
    assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["chosen"])));
    let answer = json!({"chosen": [hash(&picture(1))]});
    let (status, state) = call(&env, "POST", &format!("{run}/answer"), Some(answer.clone())).await;
    assert_eq!(status, 202, "{state}");
    fits(&documented("/api/jobs/{job_id}/recipe/answer", "post", "202"), &state, "answered");
    assert_eq!((&state["phase"], &state["question"]), (&json!("running"), &Value::Null));
    assert_eq!(call(&env, "POST", &format!("{run}/answer"), Some(answer)).await.0, 409);
    env.work().await;
    assert_eq!(call(&env, "GET", &run, None).await.1["job_status"], "succeeded");

    // Refusals name the field; what is no recipe is not found.
    let refused = |body: Value| call(&env, "POST", &start, Some(body));
    let (status, problem) = refused(json!({"recipe": "username_sweep", "input": {}})).await;
    assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["input", "username"])));
    assert_eq!(refused(json!({"recipe": "nothing"})).await.0, 404);
    let plain = json!({"adapters": ["inv_username"], "input": {"username": "ada"}});
    let (_, plain) = call(&env, "POST", &format!("/api/cases/{CASE}/jobs"), Some(plain)).await;
    let plain = plain["job_id"].as_str().unwrap();
    assert_eq!(call(&env, "GET", &format!("/api/jobs/{plain}/recipe"), None).await.0, 404);
    let (_, job) = call(&env, "GET", &format!("/api/jobs/{plain}"), None).await;
    assert!(job.get("recipe_run").is_none(), "{job}");
    env.db.drop().await;
}

#[tokio::test]
async fn core013_an_entity_offers_the_recipes_that_take_one_of_its_values() {
    let Some(env) = env(tools(), None).await else { return };
    for (id, schema, caption) in [
        ("acct", "UserAccount", "ada"),
        ("dom", "HdDomain", "example.com"),
        ("bad", "UserAccount", "refused"),
    ] {
        sqlx::query(
            "INSERT INTO graph.entity (id, case_id, schema, base_schema, caption) VALUES ($1, $2, $3, $3, $4)",
        )
        .bind(id)
        .bind(CASE)
        .bind(schema)
        .bind(caption)
        .execute(env.db.owner().pool())
        .await
        .unwrap();
    }
    let offered = async |id: &str| {
        let (status, offers) = call(&env, "GET", &format!("/api/entities/{id}/recipes"), None).await;
        assert_eq!(status, 200, "{offers}");
        fits(&documented("/api/entities/{entity_id}/recipes", "get", "200"), &offers, "offers");
        offers
    };
    let account = offered("acct").await;
    assert_eq!(account.as_array().unwrap().len(), 1);
    assert_eq!(account[0]["recipe"], "username_sweep");
    assert_eq!((&account[0]["input"], &account[0]["enabled"]), (&json!({"username": "ada"}), &json!(true)));
    // UI-011: how the recipe's last job on this value stands, whatever else it was asked.
    assert_eq!(account[0]["last_job"], Value::Null);
    let start = format!("/api/cases/{CASE}/recipes");
    for username in ["ada", "bea"] {
        let body = json!({"recipe": "username_sweep", "input": {"username": username}});
        assert_eq!(call(&env, "POST", &start, Some(body)).await.0, 202);
    }
    let last = offered("acct").await[0]["last_job"].clone();
    assert_eq!((&last["status"], &last["waiting"]), (&json!("queued"), &json!(false)));
    let (_, job) = call(&env, "GET", &format!("/api/jobs/{}", last["job_id"].as_str().unwrap()), None).await;
    assert_eq!(job["input"], json!({"username": "ada"}));
    // None of its tools is installed here, and the username's own tool refuses the other.
    assert_eq!(offered("dom").await, json!([]));
    assert_eq!(offered("bad").await, json!([]));
    assert_eq!(call(&env, "GET", "/api/entities/none/recipes", None).await.0, 404);
    env.db.drop().await;
}
