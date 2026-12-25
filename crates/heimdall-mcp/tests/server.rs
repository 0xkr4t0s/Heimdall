//! The MCP server from the outside (CORE-014, ADR-0040): who gets in, what a token may do, which
//! cases it sees, and that nothing happens without its audit entry.
#![allow(clippy::unwrap_used)]

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::*;
use heimdall_store::audit;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::OffsetDateTime;

fn echo(message: &str) -> Value {
    json!({"message": message, "steps": 1, "delay_s": 0})
}

#[tokio::test]
async fn core014_it_is_off_until_the_operator_turns_it_on() {
    let Some(env) = env().await else { return };
    let list = || Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    let access = env.send("GET", "/api/mcp/access", &[], None).await;
    assert_eq!(access.body, json!({"enabled": false, "tokens": []}));
    assert_eq!(env.send("POST", "/api/mcp", &[], list()).await.status, 404);

    // A token made while it is off opens nothing either.
    let made = env.send("POST", "/api/mcp/tokens", &[], Some(json!({"name": "Desk"}))).await;
    let auth = format!("Bearer {}", made.body["token"].as_str().unwrap());
    let with = [("authorization", auth.as_str())];
    assert_eq!(env.send("POST", "/api/mcp", &with, list()).await.status, 404);

    env.send("PUT", "/api/mcp/access", &[], Some(json!({"enabled": true}))).await;
    assert_eq!(env.send("POST", "/api/mcp", &with, list()).await.status, 200);
    env.send("PUT", "/api/mcp/access", &[], Some(json!({"enabled": false}))).await;
    assert_eq!(env.send("POST", "/api/mcp", &with, list()).await.status, 404);
    assert_eq!((env.audited("mcp.enable").await.len(), env.audited("mcp.disable").await.len()), (1, 1));
    env.db.drop().await;
}

#[tokio::test]
async fn core014_only_a_token_of_its_own_gets_in_and_never_a_web_page() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let list = || Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    let auth = format!("Bearer {token}");
    let status = async |headers: &[(&str, &str)]| env.send("POST", "/api/mcp", headers, list()).await.status;
    assert_eq!(status(&[("authorization", &auth)]).await, 200);
    assert_eq!(status(&[("authorization", &format!("bearer {token}"))]).await, 200);

    let none = env.send("POST", "/api/mcp", &[], list()).await;
    assert_eq!((none.status, none.headers["www-authenticate"].to_str().unwrap()), (401, "Bearer"));
    for wrong in [format!("Bearer {token}x"), format!("Basic {token}"), token.clone(), "Bearer hdmcp_".into()]
    {
        assert_eq!(status(&[("authorization", &wrong)]).await, 401, "{wrong}");
    }
    assert_eq!(status(&[("authorization", &auth), ("authorization", &auth)]).await, 401);
    assert_eq!(status(&[("cookie", &format!("heimdall_session={token}"))]).await, 401);
    for origin in ["http://127.0.0.1:8080", "https://evil.example", "null"] {
        assert_eq!(status(&[("authorization", &auth), ("origin", origin)]).await, 403, "{origin}");
    }

    let access = env.send("GET", "/api/mcp/access", &[], None).await.body;
    assert!(access["tokens"][0]["last_used_at"].is_string());
    let id = access["tokens"][0]["id"].as_str().unwrap();
    assert_eq!(env.send("DELETE", &format!("/api/mcp/tokens/{id}"), &[], None).await.status, 204);
    assert_eq!(status(&[("authorization", &auth)]).await, 401);
    assert_eq!(env.send("DELETE", &format!("/api/mcp/tokens/{id}"), &[], None).await.status, 404);
    env.db.drop().await;
}

#[tokio::test]
async fn nfr008_a_token_is_shown_once_and_kept_only_as_a_hash() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk  lamp", true).await;
    assert!(token.starts_with("hdmcp_") && token.len() == 49);
    let access = env.send("GET", "/api/mcp/access", &[], None).await.body;
    assert_eq!(access["tokens"][0]["name"], "Desk lamp");
    assert!(!access.to_string().contains(&token) && !access.to_string().contains(&hash(&token)));
    let kept: Vec<Value> = heimdall_store::sqlx::query_scalar(
        "SELECT value FROM core.setting UNION ALL SELECT details FROM core.audit_log",
    )
    .fetch_all(env.db.owner().pool())
    .await
    .unwrap();
    assert!(!json!(kept).to_string().contains(&token[6..]));

    let make = async |body: Value| {
        let made = env.send("POST", "/api/mcp/tokens", &[], Some(body)).await;
        (made.status, made.body["detail"].as_str().unwrap_or_default().to_owned())
    };
    assert_eq!(make(json!({"name": "DESK LAMP"})).await.0, 409);
    assert_eq!(make(json!({"name": " "})).await.0, 409);
    assert_eq!(make(json!({"name": "x".repeat(61)})).await.0, 409);
    assert_eq!(make(json!({})).await.0, 422);
    for i in 1..20 {
        assert_eq!(make(json!({"name": format!("t{i}")})).await.0, 201);
    }
    assert_eq!(make(json!({"name": "one more"})).await.0, 409);
    assert_eq!(env.audited("mcp.client_create").await.len(), 20);
    env.db.drop().await;
}

/// Arguments that make every tool answer, on what a case holds.
fn sample(tool: &str, held: &Held) -> Value {
    let case = held.case;
    match tool {
        "list_cases" | "list_adapters" | "list_recipes" => json!({}),
        "get_entity_types" => json!({"type": "Person"}),
        "find_entities" => json!({"case_id": case, "where": [{"type": {"is": ["Person"]}}]}),
        "count_entities" => json!({"case_id": case, "by": [{"by": {"field": "type"}}]}),
        "read_case" | "list_notes" | "list_entities" | "get_graph" | "list_evidence" | "get_timeline"
        | "list_jobs" => json!({"case_id": case}),
        "search_case" => json!({"case_id": case, "query": "crane"}),
        "get_entity" => json!({"entity_id": held.person}),
        "read_evidence_text" => json!({"case_id": case, "sha256": held.page}),
        "view_image" => json!({"case_id": case, "sha256": held.image}),
        "get_job" | "get_job_results" | "cancel_job" => json!({"job_id": held.job}),
        "get_adapter" => json!({"adapter": "demo_echo"}),
        "run_adapter" => json!({"case_id": case, "adapter": "demo_echo", "input": echo("hello")}),
        "run_recipe" => {
            json!({"case_id": case, "recipe": "domain_pivot", "input": {"domain": "example.org"}})
        }
        other => panic!("no sample for {other}"),
    }
}

fn listed(answer: &Answer) -> Vec<String> {
    let tools = answer.body["result"]["tools"].as_array().unwrap();
    tools.iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn core014_every_tool_answers_and_every_call_is_audited() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    let tools = listed(&env.ask(&token, "tools/list", json!({})).await);
    let held = &env.cases[0];
    for tool in tools.iter().filter(|t| *t != "cancel_job") {
        env.ok(&token, tool, sample(tool, held)).await;
    }
    let audited = env.audited("mcp.call").await;
    let names: Vec<&str> = audited.iter().map(|a| a.3["tool"].as_str().unwrap()).collect();
    assert_eq!(names, tools.iter().filter(|t| *t != "cancel_job").collect::<Vec<_>>());
    for (actor, case, subject, details) in &audited {
        let tool = details["tool"].as_str().unwrap();
        assert_eq!((actor.as_str(), &details["outcome"]), ("mcp:Desk", &json!("ok")));
        assert_eq!(
            details["arguments"].get("case_id").is_some() || subject.is_some(),
            case.is_some(),
            "{tool}"
        );
        if tool == "run_adapter" {
            assert_eq!(details["arguments"]["input"]["message"], "hello");
        }
    }
    let mut conn = env.db.owner().acquire().await.unwrap();
    assert!(audit::verify_chain(&mut conn).await.unwrap().ok);
    drop(conn);
    env.db.drop().await;
}

#[tokio::test]
async fn core014_what_a_case_holds_can_be_read() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let held = &env.cases[0];

    let case = env.ok(&token, "read_case", json!({"case_id": OPEN})).await;
    assert_eq!((&case["brief"], &case["entities_total"]), (&json!("About the crane"), &json!(2)));
    assert!(case.get("suggested_runs").is_none(), "a reading token can't start them");
    let graph = env.ok(&token, "get_graph", json!({"case_id": OPEN, "entity_id": held.person})).await;
    assert_eq!(
        (graph["entities"].as_array().unwrap().len(), graph["links"].as_array().unwrap().len()),
        (2, 1)
    );
    let person = env.ok(&token, "get_entity", json!({"entity_id": held.person})).await;
    assert_eq!(person["statements"][0]["value"], "Crane Driver");
    let found = env.ok(&token, "search_case", json!({"case_id": OPEN, "query": "painted"})).await;
    assert_eq!(found["hits"].as_array().unwrap().len(), 1);

    let text = json!({"case_id": OPEN, "sha256": held.page});
    let page = env.ok(&token, "read_evidence_text", text).await;
    assert!(page["text"].as_str().unwrap().contains("The crane was painted red in May."));
    assert_eq!(
        (&page["next_offset"], &page["source_url"]),
        (&Value::Null, &json!("https://harbour.example/"))
    );
    let rest = env
        .ok(&token, "read_evidence_text", json!({"case_id": OPEN, "sha256": held.page, "offset": 10}))
        .await;
    let (all, rest) = (page["text"].as_str().unwrap(), rest["text"].as_str().unwrap());
    assert_eq!(&all[10..], rest);
    let why = env.refused(&token, "read_evidence_text", json!({"case_id": OPEN, "sha256": held.image})).await;
    assert!(why.contains("image/png"), "{why}");

    let (mut cursor, mut files) = (Value::Null, Vec::new());
    loop {
        let args = json!({"case_id": OPEN, "limit": 1, "cursor": cursor});
        let list = env.ok(&token, "list_evidence", args).await;
        files.push(list["evidence"][0]["sha256"].as_str().unwrap().to_owned());
        cursor = list["next_cursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    assert!(files.contains(&held.page) && files.contains(&held.image) && files.len() == 3, "{files:?}");

    let job = env.ok(&token, "get_job", json!({"job_id": held.job, "wait_s": 25})).await;
    assert_eq!((&job["status"], &job["waits_for"]), (&json!("succeeded"), &Value::Null));
    let first = env.ok(&token, "get_job_results", json!({"job_id": held.job, "limit": 1})).await;
    assert_eq!(first["results"].as_array().unwrap().len(), 1);
    env.db.drop().await;
}

#[tokio::test]
async fn ai008_an_image_is_shown_without_what_its_file_says() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let args = json!({"case_id": OPEN, "sha256": env.cases[0].image});
    let (failed, content) = env.call(&token, "view_image", args).await;
    assert!(!failed);
    assert_eq!(content[1]["type"], "image");
    let sent = STANDARD.decode(content[1]["data"].as_str().unwrap()).unwrap();
    let has = |bytes: &[u8]| bytes.windows(5).any(|w| w == b"51.5N");
    assert!(has(&picture(10)) && !has(&sent));
    assert_eq!(serde_json::from_str::<Value>(content[0]["text"].as_str().unwrap()).unwrap()["width"], 8);
    env.db.drop().await;
}

/// MV-020: no model here takes a video, so the refusal says how to look at one.
#[tokio::test]
async fn core014_a_video_is_looked_at_through_media_watch() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    env.sql("UPDATE evidence.item SET mime = 'video/mp4' WHERE mime LIKE 'image/%'").await;
    let args = json!({"case_id": OPEN, "sha256": env.cases[0].image});
    let why = env.refused(&token, "view_image", args).await;
    assert!(why.contains("video/mp4") && why.contains("media_watch"), "{why}");
    let watch = env.ok(&token, "get_adapter", json!({"adapter": "media_watch"})).await;
    assert_eq!(watch["name"], "media_watch");
    env.db.drop().await;
}

#[tokio::test]
async fn ai006_a_case_kept_from_hosted_models_is_not_there() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    let cases = env.ok(&token, "list_cases", json!({})).await;
    let ids: Vec<&Value> = cases["cases"].as_array().unwrap().iter().map(|c| &c["id"]).collect();
    assert_eq!(ids, [OPEN]);

    let tools = listed(&env.ask(&token, "tools/list", json!({})).await);
    let jobs = env.count("SELECT count(*) FROM jobs.job").await;
    let nowhere = Held {
        case: "01JF0000000000000000000CA9",
        person: "nobody".into(),
        page: "0".repeat(64),
        image: "0".repeat(64),
        job: "01JF0000000000000000000JB9".into(),
    };
    let keyless = ["list_cases", "list_adapters", "list_recipes", "get_adapter", "get_entity_types"];
    for tool in tools.iter().filter(|t| !keyless.contains(&t.as_str())) {
        let missing = env.refused(&token, tool, sample(tool, &nowhere)).await;
        for held in &env.cases[1..] {
            // The same words as for a case that isn't there.
            assert_eq!(env.refused(&token, tool, sample(tool, held)).await, missing, "{tool}");
        }
    }
    assert_eq!(env.count("SELECT count(*) FROM jobs.job").await, jobs);
    // Nor through the open case, with a file, an entity of the other.
    let other = &env.cases[1];
    for tool in ["view_image", "read_evidence_text"] {
        env.refused(&token, tool, json!({"case_id": OPEN, "sha256": other.image})).await;
    }
    env.refused(&token, "get_graph", json!({"case_id": OPEN, "entity_id": other.person})).await;
    // The policy holds from the next call.
    env.sql(r#"UPDATE core."case" SET llm_policy = 'local_only'"#).await;
    env.refused(&token, "read_case", json!({"case_id": OPEN})).await;
    env.db.drop().await;
}

/// GRAPH-011 over MCP: a query reads the open cases and no others, however it is put.
#[tokio::test]
async fn ai006_a_graph_query_stays_in_the_open_cases() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let (open, local) = (&env.cases[0], &env.cases[1]);
    let person = json!({"type": {"is": ["Person"]}});
    let ids = |found: &Value| -> Vec<String> {
        let items = found["items"].as_array().unwrap();
        items.iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect()
    };

    // The same person is in all three cases; without a case, only the open one counts.
    let found = env.ok(&token, "find_entities", json!({"where": [person], "columns": ["name"]})).await;
    assert_eq!((ids(&found), &found["total"]), (vec![open.person.clone()], &json!(1)));
    assert_eq!(found["items"][0]["values"]["name"]["values"][0]["value"], "Crane Driver");
    let counted =
        env.ok(&token, "count_entities", json!({"where": [person], "by": [{"by": {"field": "case"}}]})).await;
    assert_eq!(counted["total"], 1);
    assert_eq!(counted["counts"][0]["buckets"].as_array().unwrap().len(), 1);
    assert_eq!(counted["counts"][0]["buckets"][0]["value"], open.case);

    // Through a link, and by the ids of the other case.
    let linked = json!({"linked": {"by": ["owner"], "to": {"find": {"where": [person]}}}});
    let found = env.ok(&token, "find_entities", json!({"where": [linked]})).await;
    assert_eq!((&found["total"], &found["items"][0]["schema"]), (&json!(1), &json!("UserAccount")));
    let theirs = json!({"in": {"ids": [local.person]}});
    assert_eq!(env.ok(&token, "find_entities", json!({"where": [theirs]})).await["total"], 0);

    // Naming a case that isn't open says what naming one that isn't there says, at any depth.
    let naming = |id: &str| {
        let inner = json!({"linked": {"to": {"find": {"where": [{"not": {"case": [id]}}]}}}});
        json!({"where": [inner]})
    };
    let missing = env.refused(&token, "find_entities", naming("01JF0000000000000000000CA9")).await;
    assert_eq!(env.refused(&token, "find_entities", naming(local.case)).await, missing);
    env.ok(&token, "find_entities", naming(open.case)).await;

    // A saved set may be another case's question.
    let saved = env.refused(&token, "find_entities", json!({"where": [{"in": {"saved": "x"}}]})).await;
    assert!(saved.contains("saved sets"), "{saved}");
    env.db.drop().await;
}

/// What doesn't fit the model is answered with what would, and a page goes on where it ended.
#[tokio::test]
async fn graph011_a_query_explains_itself_and_pages() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let wrong = json!({"where": [{"type": {"is": ["Persn"]}}]});
    let why = env.refused(&token, "find_entities", wrong).await;
    assert!(why.contains("- where.0.type.is.0: no type is called Persn"), "{why}");
    let why = env.refused(&token, "find_entities", json!({"columns": ["nam"]})).await;
    assert!(why.contains("- columns.0: "), "{why}");
    env.refused(&token, "find_entities", json!({"where": [{"nonsense": 1}]})).await;

    let all = env.ok(&token, "find_entities", json!({"case_id": OPEN})).await;
    let mut seen = Vec::new();
    let mut cursor = json!("");
    while !cursor.is_null() {
        let page = json!({"case_id": OPEN, "limit": 1, "cursor": cursor});
        let page = env.ok(&token, "find_entities", page).await;
        seen.extend(page["items"].as_array().unwrap().clone());
        cursor = page["next_cursor"].clone();
    }
    assert_eq!(json!(seen), all["items"]);
    assert_eq!(all["total"], seen.len());

    let types = env.ok(&token, "get_entity_types", json!({})).await;
    assert!(types["things"].as_array().unwrap().contains(&json!("HdDomain")));
    assert!(types["links"].as_array().unwrap().contains(&json!("Ownership")));
    let person = env.ok(&token, "get_entity_types", json!({"type": "Person"})).await;
    let names: Vec<&str> =
        person["properties"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"birthDate") && names.contains(&"name"), "{names:?}");
    env.refused(&token, "get_entity_types", json!({"type": "Nothing"})).await;
    env.db.drop().await;
}

#[tokio::test]
async fn core014_a_run_is_an_ordinary_job_with_the_token_as_its_actor() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    let run = json!({"case_id": OPEN, "adapter": "demo_echo", "input": echo("from outside")});
    let job = env.ok(&token, "run_adapter", run).await;
    let id = job["id"].as_str().unwrap();
    assert_eq!((&job["status"], &job["runs"][0]["status"]), (&json!("queued"), &json!("queued")));
    let made = env.audited("job.create").await.pop().unwrap();
    assert_eq!((made.0.as_str(), made.2.as_deref()), ("mcp:Desk", Some(id)));
    assert_eq!(env.audited("mcp.call").await.pop().unwrap().2.as_deref(), Some(id));

    let waiting = env.ok(&token, "get_job", json!({"job_id": id, "wait_s": 1})).await;
    assert_eq!(waiting["status"], "queued");
    let (done, ()) = tokio::join!(env.ok(&token, "get_job", json!({"job_id": id, "wait_s": 20})), env.work());
    assert_eq!(done["status"], "succeeded");
    let found = env.ok(&token, "get_job_results", json!({"job_id": id})).await;
    assert!(found.to_string().contains("from outside"), "{found}");
    let jobs = env.ok(&token, "list_jobs", json!({"case_id": OPEN})).await;
    assert_eq!((&jobs["jobs"][0]["id"], &jobs["jobs"][0]["adapters"]), (&json!(id), &json!(["demo_echo"])));

    let recipe = json!({"case_id": OPEN, "recipe": "domain_pivot", "input": {"domain": "example.org"}});
    let job = env.ok(&token, "run_recipe", recipe).await;
    assert_eq!((&job["recipe"], &job["recipe_run"]["phase"]), (&json!("domain_pivot"), &json!("running")));
    assert_eq!(env.audited("job.create").await.pop().unwrap().0, "mcp:Desk");
    env.db.drop().await;
}

#[tokio::test]
async fn core014_what_the_operator_does_not_allow_does_not_run() {
    let Some(env) = env().await else { return };
    let (reader, runner) = (env.token("Reader", false).await, env.token("Runner", true).await);
    let before = env.count("SELECT count(*) FROM jobs.job").await;
    let run = |adapter: &str, input: Value| json!({"case_id": OPEN, "adapter": adapter, "input": input});
    let why = env.refused(&reader, "run_adapter", run("demo_echo", echo("x"))).await;
    assert!(why.contains("only reads"), "{why}");
    let refused =
        async |adapter: &str, input: Value| env.refused(&runner, "run_adapter", run(adapter, input)).await;
    assert!(refused("ai_summary", json!({})).await.contains("asks an AI model"));
    assert!(refused("media_transcribe_language", json!({})).await.contains("the operator starts"));
    assert!(refused("nothing", json!({})).await.contains("no adapter"));
    let archive = refused("capture_page", json!({"url": "https://example.org/", "archive": true})).await;
    assert!(archive.contains("noisy"), "{archive}");
    let field = refused("demo_echo", json!({"steps": 1})).await;
    assert!(field.contains("message"), "names the field: {field}");
    env.sql(r#"INSERT INTO core.setting VALUES ('adapter:demo_echo', '{"enabled": false}')"#).await;
    assert!(refused("demo_echo", echo("x")).await.contains("off"));
    env.sql(r#"DELETE FROM core.setting WHERE key = 'adapter:demo_echo'"#).await;
    env.sql(r#"UPDATE core."case" SET status = 'archived'"#).await;
    assert!(refused("demo_echo", echo("x")).await.contains("archived"));
    // An archived case can still be read.
    env.ok(&runner, "read_case", json!({"case_id": OPEN})).await;

    assert_eq!(env.count("SELECT count(*) FROM jobs.job").await, before);
    let audited = env.audited("mcp.call").await;
    assert_eq!(audited.iter().filter(|a| a.3["outcome"] == "refused").count(), 8);
    assert!(audited[0].3["reason"].as_str().unwrap().contains("only reads"));
    env.db.drop().await;
}

#[tokio::test]
async fn core014_an_assistant_cancels_only_jobs_an_assistant_started() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    env.sql("UPDATE jobs.job SET status = 'running'; UPDATE jobs.adapter_run SET status = 'queued'").await;
    let why = env.refused(&token, "cancel_job", json!({"job_id": env.cases[0].job})).await;
    assert!(why.contains("operator started"), "{why}");
    let run = json!({"case_id": OPEN, "adapter": "demo_echo", "input": echo("x")});
    let job = env.ok(&token, "run_adapter", run).await;
    let cancelled = env.ok(&token, "cancel_job", json!({"job_id": job["id"]})).await;
    assert_eq!(
        (&cancelled["status"], &cancelled["runs"][0]["status"]),
        (&json!("cancelled"), &json!("cancelled"))
    );
    let entry = env.audited("job.cancel").await.pop().unwrap();
    assert_eq!((entry.0.as_str(), entry.2.as_deref()), ("mcp:Desk", job["id"].as_str()));
    let why = env.refused(&token, "cancel_job", json!({"job_id": job["id"]})).await;
    assert!(why.contains("already ended"), "{why}");
    env.db.drop().await;
}

#[tokio::test]
async fn core014_a_call_that_cannot_be_recorded_is_not_answered() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    let before = env.count("SELECT count(*) FROM jobs.job").await;
    env.sql("REVOKE INSERT ON core.audit_log FROM heimdall_app").await;
    let run = json!({"case_id": OPEN, "adapter": "demo_echo", "input": echo("x")});
    for (tool, args) in [("run_adapter", run), ("read_case", json!({"case_id": OPEN})), ("nope", json!({}))] {
        let answer = env.ask(&token, "tools/call", json!({"name": tool, "arguments": args})).await;
        assert_eq!(answer.body["error"]["code"], -32603, "{tool}: {}", answer.body);
        assert!(answer.body.get("result").is_none());
    }
    assert_eq!(env.count("SELECT count(*) FROM jobs.job").await, before);
    env.db.drop().await;
}

#[tokio::test]
async fn core014_a_runaway_client_is_held_to_its_rate() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    let access = env.send("GET", "/api/mcp/access", &[], None).await.body;
    let id = access["tokens"][0]["id"].as_str().unwrap();
    let minute = OffsetDateTime::now_utc().unix_timestamp() / 60;
    let set = async |what: &str, n: i64| {
        for m in [minute, minute + 1] {
            let mut redis = env.deps.redis.clone();
            let key = format!("mcp:{what}:{id}:{m}");
            redis::cmd("SET").arg(key).arg(n).arg("EX").arg(120).query_async::<()>(&mut redis).await.unwrap();
        }
    };
    set("runs", 20).await;
    let run = json!({"case_id": OPEN, "adapter": "demo_echo", "input": echo("x")});
    assert!(env.refused(&token, "run_adapter", run.clone()).await.contains("20 a minute"));
    env.ok(&token, "list_cases", json!({})).await; // reading goes on
    set("calls", 120).await;
    for _ in 0..3 {
        assert!(env.refused(&token, "list_cases", json!({})).await.contains("120 a minute"));
    }
    // Two limits were passed, each recorded once, beside the call that went through.
    assert_eq!(env.audited("mcp.call").await.len(), 3);
    env.db.drop().await;
}

#[tokio::test]
async fn both_generations_of_clients_are_served() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", false).await;
    let found = env.ask(&token, "server/discover", json!({})).await;
    assert_eq!(found.body["result"]["capabilities"], json!({"tools": {}}));
    let list = env.ask(&token, "tools/list", json!({})).await;
    assert_eq!((&list.body["result"]["cacheScope"], listed(&list).len()), (&json!("private"), 20));
    let gone = env.ask(&token, "resources/list", json!({})).await;
    assert_eq!((gone.status, &gone.body["error"]["code"]), (404, &json!(-32601)));
    let odd = env.ask(&token, "tools/call", json!({"name": "drop_table"})).await;
    assert_eq!((&odd.body["error"]["code"], &odd.body["id"]), (&json!(-32602), &json!(7)));

    let auth = format!("Bearer {token}");
    let legacy = async |body: Value| {
        let headers = [("authorization", auth.as_str()), ("mcp-protocol-version", "2025-11-25")];
        env.send("POST", "/api/mcp", &headers, Some(body)).await
    };
    let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let init = legacy(init).await;
    assert_eq!(init.body["result"]["protocolVersion"], "2025-11-25");
    assert!(!init.headers.contains_key("mcp-session-id"));
    let noted = legacy(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    assert_eq!((noted.status, noted.body), (202, Value::Null));
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_cases"}});
    let called = legacy(call).await;
    assert_eq!((called.status, &called.body["result"]["isError"]), (200, &json!(false)));
    assert!(called.body["result"].get("resultType").is_none());
    let long = json!({"jsonrpc": "2.0", "id": 1, "method": "x".repeat(300_000)});
    assert_eq!(legacy(long).await.status, 413);
    env.db.drop().await;
}

#[tokio::test]
async fn arguments_that_do_not_fit_are_explained() {
    let Some(env) = env().await else { return };
    let token = env.token("Desk", true).await;
    assert!(env.refused(&token, "read_case", json!({})).await.contains("case_id"));
    let extra = env.refused(&token, "read_case", json!({"case_id": OPEN, "all": true})).await;
    assert!(extra.contains("all"), "{extra}");
    assert!(env.refused(&token, "list_cases", json!({"status": "a\0b"})).await.contains("NUL"));
    let kinds = json!({"case_id": OPEN, "query": "x", "kinds": ["person"]});
    assert!(env.refused(&token, "search_case", kinds).await.contains("entity, note"));
    let answer = env.ask(&token, "tools/call", json!({"name": "read_case", "arguments": [1]})).await;
    assert_eq!(answer.body["error"]["code"], -32602);
    env.db.drop().await;
}

/// A recipe must not become a way to spend the operator's AI budget from outside.
#[tokio::test]
async fn a_recipe_that_uses_an_ai_adapter_is_neither_offered_nor_started() {
    let Some(env) = env().await else { return };
    let token = env.token("Runner", true).await;
    let before = env.count("SELECT count(*) FROM jobs.job").await;
    let listed = env.ok(&token, "list_recipes", json!({})).await;
    let listed: Vec<&str> =
        listed["recipes"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    let registry = heimdall_adapters::registry(&[]).unwrap();
    let mut asking = Vec::new();
    for recipe in heimdall_recipes::RECIPES {
        let asks = registry.iter().filter(|r| r.adapter.meta().kind.as_str() == "ai").any(|r| {
            recipe.tools().iter().any(|tool| match tool.strip_suffix('*') {
                Some(prefix) => r.name().starts_with(prefix),
                None => r.name() == *tool,
            })
        });
        assert_eq!(listed.contains(&recipe.name()), !asks, "{}", recipe.name());
        if asks {
            let run = json!({"case_id": OPEN, "recipe": recipe.name(), "input": {}});
            let why = env.refused(&token, "run_recipe", run).await;
            assert!(why.contains("asks an AI model"), "{}: {why}", recipe.name());
            asking.push(recipe.name());
        }
    }
    assert_eq!(asking, ["site_watch"]);
    assert_eq!(env.count("SELECT count(*) FROM jobs.job").await, before);
    env.db.drop().await;
}
