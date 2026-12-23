//! Decisions on AI proposals and their undo (UI-014): what one takes back, and what stops it.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

mod support;

use heimdall_ftm::Props;
use heimdall_graph::decisions::{self, Action, Choice};
use heimdall_graph::proposals;
use heimdall_graph::resolution::{list_suggestions, merge, split, undo_merge};
use heimdall_graph::service::{Origin, Source, WriteOptions, retract_statement, write_entity};
use heimdall_graph::{GraphError, imports};
use heimdall_store::audit;
use heimdall_store::sqlx::{self, PgConnection};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use support::{Api, stream};

/// The call's answer, in a transaction of its own that a refusal rolls back.
macro_rules! run {
    ($api:expr, $conn:ident => $call:expr) => {{
        let mut tx = $api.runtime.begin().await.unwrap();
        let $conn = &mut *tx;
        let out = $call.await;
        match out {
            Ok(_) => tx.commit().await.unwrap(),
            Err(_) => tx.rollback().await.unwrap(),
        }
        out
    }};
}

fn adapter(name: &str) -> Source {
    Source {
        origin: Origin::Adapter,
        actor: format!("adapter:{name}"),
        adapter: Some(name.to_owned()),
        confidence: 0.9,
        ..Source::operator()
    }
}

async fn ai_run(api: &Api, case_id: &str) -> String {
    let (job, run) = (heimdall_core::new_id(), heimdall_core::new_id());
    let mut conn = api.owner.acquire().await.unwrap();
    sqlx::query("INSERT INTO jobs.job (id, case_id, input) VALUES ($1, $2, '{}')")
        .bind(&job)
        .bind(case_id)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue) \
         VALUES ($1, $2, 'ai_extract', '1', 'x', '{}', 'ai')",
    )
    .bind(&run)
    .bind(&job)
    .execute(&mut *conn)
    .await
    .unwrap();
    run
}

fn ai(run: &str, evidence: Option<&str>) -> Source {
    let meta = json!({"provider": "fake", "model": "m1", "prompt": "extract.v1"});
    Source::for_run("ai_extract", "ai", run, evidence, None, meta.as_object().cloned())
}

/// The proposal's id.
async fn propose(api: &Api, case_id: &str, run: &str, schema: &str, props: &[(&str, &str)]) -> String {
    format!("{run}.{}", api.write(case_id, schema, props, ai(run, None)).await)
}

fn entity_of(pid: &str) -> &str {
    pid.split_once('.').unwrap().1
}

fn all(pids: &[&String]) -> Vec<Choice> {
    pids.iter()
        .map(|p| Choice { proposal_id: (*p).clone(), statement_ids: None, edits: Vec::new() })
        .collect()
}

async fn accept(api: &Api, case_id: &str, pids: &[&String]) -> String {
    let choices = all(pids);
    let (decision, refused) =
        run!(api, c => decisions::decide(c, case_id, Action::Accept, &choices, "operator")).unwrap();
    assert_eq!(refused, vec![]);
    decision.id
}

async fn undo(api: &Api, id: &str) -> Result<decisions::Undone, String> {
    run!(api, c => decisions::undo(c, id, "operator")).map_err(|err| {
        let (status, detail) = err.refusal().unwrap();
        assert_eq!(status, 409);
        detail.to_owned()
    })
}

/// Everything the case holds, but for when an entity was last touched, what is on record of merges that
/// were undone and values that were taken back, and open suggestions that a merge has overtaken: one of
/// the two was merged away, or a person and a company are left of them. An undo that comes by one of those
/// clears it away.
async fn held(api: &Api, case_id: &str) -> Value {
    let mut conn = api.owner.acquire().await.unwrap();
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(e) - 'updated_at' FROM graph.entity e WHERE case_id = $1 \
         UNION ALL SELECT to_jsonb(st) - 'search_tsv' FROM graph.statement st \
             WHERE case_id = $1 AND retracted_at IS NULL \
         UNION ALL SELECT to_jsonb(e) - 'id' FROM graph.edge e WHERE case_id = $1 \
         UNION ALL SELECT to_jsonb(l) FROM graph.merge_log l WHERE case_id = $1 AND undone_at IS NULL \
         UNION ALL SELECT to_jsonb(s) - '{id,created_at,updated_at}'::text[] FROM graph.merge_suggestion s \
             WHERE case_id = $1 AND NOT (status = 'open' AND ( \
                 SELECT bool_or(e.merged_into IS NOT NULL) OR array_agg(e.schema::text) @> '{Person,Company}' \
                 FROM graph.entity e WHERE e.id IN (s.entity_a, s.entity_b)))",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let mut rows: Vec<String> = rows.iter().map(Value::to_string).collect();
    rows.sort();
    json!(rows)
}

async fn merged_into(api: &Api, id: &str) -> Option<String> {
    let mut conn = api.owner.acquire().await.unwrap();
    sqlx::query_scalar("SELECT merged_into FROM graph.entity WHERE id = $1")
        .bind(id)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

async fn open(api: &Api, case_id: &str) -> Vec<String> {
    let mut conn = api.runtime.acquire().await.unwrap();
    let found = proposals::list_proposals(&mut conn, case_id, 500).await.unwrap();
    let mut ids: Vec<String> = found.into_iter().map(|p| p.id).collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn ui014_undo_takes_back_edits_what_came_along_and_merges() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let known = api
        .write(&cid, "Person", &[("name", "J. Kovacs"), ("email", "jana@northwind.example")], adapter("a"))
        .await;
    let run = ai_run(&api, &cid).await;
    let person =
        propose(&api, &cid, &run, "Person", &[("name", "Jana Kovacs"), ("email", "jana@northwind.example")])
            .await;
    let company = propose(&api, &cid, &run, "Company", &[("name", "Northwind")]).await;
    let owns = propose(
        &api,
        &cid,
        &run,
        "Ownership",
        &[("owner", entity_of(&person)), ("asset", entity_of(&company)), ("role", "director")],
    )
    .await;
    let before = held(&api, &cid).await;

    let mut conn = api.runtime.acquire().await.unwrap();
    let listed = proposals::list_proposals(&mut conn, &cid, 500).await.unwrap();
    let role = listed.iter().find(|p| p.id == owns).unwrap();
    let role = role.statements.iter().find(|st| st.prop == "role").unwrap().id;
    let choice =
        Choice { proposal_id: owns.clone(), statement_ids: None, edits: vec![(role, "CEO".to_owned())] };
    let (decision, refused) =
        run!(api, c => decisions::decide(c, &cid, Action::Accept, std::slice::from_ref(&choice), "operator"))
            .unwrap();
    assert_eq!(refused, vec![]);
    assert_eq!(decision.merged, 1);
    assert_eq!(decision.proposals.len(), 3);
    let own = &decision.proposals[0];
    assert_eq!((own.proposal.id.as_str(), own.came_along, own.brought_in), (owns.as_str(), false, true));
    assert_eq!(own.edits, BTreeMap::from([(role, "CEO".to_owned())]));
    assert!(decision.proposals[1..].iter().all(|p| p.came_along && p.brought_in));
    assert_eq!(merged_into(&api, entity_of(&person)).await, Some(known.clone()));
    assert_eq!(open(&api, &cid).await, Vec::<String>::new());

    let done = undo(&api, &decision.id).await.unwrap();
    let mut wait = vec![person.clone(), company, owns];
    wait.sort();
    assert_eq!((done.proposal_ids, done.unmerged), (wait.clone(), 1));
    assert_eq!(open(&api, &cid).await, wait);
    assert_eq!(held(&api, &cid).await, before);
    // The pair isn't kept apart: accepting again merges again.
    let again = accept(&api, &cid, &[&person]).await;
    assert_eq!(merged_into(&api, entity_of(&person)).await, Some(known));
    assert_eq!(undo(&api, &decision.id).await.unwrap_err(), "this decision was already undone");
    undo(&api, &again).await.unwrap();
    assert_eq!(held(&api, &cid).await, before);
    drop(conn);
    let mut conn = api.owner.acquire().await.unwrap();
    assert!(audit::verify_chain(&mut conn).await.unwrap().ok);
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn ui014_a_rejection_and_the_old_routes_can_be_undone() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let run = ai_run(&api, &cid).await;
    let person = propose(&api, &cid, &run, "Person", &[("name", "Ann Lee")]).await;
    let account =
        propose(&api, &cid, &run, "UserAccount", &[("username", "ann"), ("owner", entity_of(&person))]).await;
    let before = held(&api, &cid).await;
    let (status, _) = api.send("POST", &format!("/api/ai/proposals/{person}/reject"), None).await;
    assert_eq!(status, 200);
    // The account links to a person who was turned down.
    let body = json!({"action": "accept", "proposals": [{"id": account}]});
    let (status, text) = api.send("POST", &format!("/api/cases/{cid}/ai/decisions"), Some(body)).await;
    assert_eq!(status, 409, "{text}");
    assert!(text.contains("isn't in the graph"), "{text}");

    let (_, text) = api.send("GET", &format!("/api/cases/{cid}/ai/decisions"), None).await;
    let listed: Value = serde_json::from_str(&text).unwrap();
    let decision = &listed["items"][0];
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(decision["action"], "reject");
    let shown = &decision["proposals"][0];
    assert_eq!((&shown["id"], &shown["caption"]), (&json!(person), &json!("Ann Lee")));
    assert_eq!((&shown["statements"][0]["accepted"], &shown["brought_in"]), (&json!(false), &json!(false)));
    let undo = format!("/api/ai/decisions/{}/undo", decision["id"].as_str().unwrap());
    let (status, text) = api.send("POST", &undo, None).await;
    assert_eq!(status, 200, "{text}");
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["proposal_ids"], json!([person]));
    assert_eq!(held(&api, &cid).await, before);
    assert_eq!(api.send("POST", &undo, None).await.0, 409);
    assert_eq!(api.send("POST", "/api/ai/decisions/nope/undo", None).await.0, 404);

    let (status, _) = api.send("POST", &format!("/api/ai/proposals/{account}/accept"), Some(json!({}))).await;
    assert_eq!(status, 200);
    let (_, text) = api.send("GET", &format!("/api/cases/{cid}/ai/decisions?limit=1"), None).await;
    let decision = serde_json::from_str::<Value>(&text).unwrap()["items"][0].clone();
    assert_eq!(decision["proposals"][0]["targets"], json!({entity_of(&person): "Ann Lee"}));
    assert_eq!(decision["proposals"][1]["came_along"], true);
    let undo = format!("/api/ai/decisions/{}/undo", decision["id"].as_str().unwrap());
    assert_eq!(api.send("POST", &undo, None).await.0, 200);
    assert_eq!(held(&api, &cid).await, before);
    api.drop().await;
}

#[tokio::test]
async fn ui014_all_at_once_is_one_decision_and_keeps_the_operators_edits() {
    let Some(api) = Api::new().await else { return };
    let (cid, other) = (api.case().await, api.case().await);
    let run = ai_run(&api, &cid).await;
    let person = propose(&api, &cid, &run, "Person", &[("name", "Ann Lee")]).await;
    let gone = propose(&api, &cid, &run, "Person", &[("name", "Bob Ray")]).await;
    let ann =
        propose(&api, &cid, &run, "UserAccount", &[("username", "ann"), ("owner", entity_of(&person))]).await;
    let bob =
        propose(&api, &cid, &run, "UserAccount", &[("username", "bob"), ("owner", entity_of(&gone))]).await;
    let elsewhere = ai_run(&api, &other).await;
    let elsewhere = propose(&api, &other, &elsewhere, "Person", &[("name", "Eve Fox")]).await;
    run!(api, c => proposals::reject(c, &gone, "operator")).unwrap();
    let before = held(&api, &cid).await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let name = proposals::list_proposals(&mut conn, &cid, 500).await.unwrap();
    let name = name.iter().find(|p| p.id == person).unwrap().statements[0].id;
    drop(conn);

    // The account comes first and links to the person, whose name the operator edited.
    let body = json!({"action": "accept", "proposals": [
        {"id": ann}, {"id": bob}, {"id": elsewhere}, {"id": ann},
        {"id": person, "edits": {name.to_string(): "Ann B. Lee"}},
    ]});
    let (status, text) = api.send("POST", &format!("/api/cases/{cid}/ai/decisions"), Some(body)).await;
    assert_eq!(status, 200, "{text}");
    let done: Value = serde_json::from_str(&text).unwrap();
    let refused: Vec<&Value> = done["refused"].as_array().unwrap().iter().map(|r| &r["id"]).collect();
    assert_eq!(refused, vec![&json!(bob), &json!(elsewhere)]);
    let why = done["refused"][0]["detail"].as_str().unwrap();
    assert!(why.contains("isn't in the graph"), "{why}");
    assert_eq!(done["refused"][1]["detail"], "proposal not found");
    let decided = done["decision"]["proposals"].as_array().unwrap();
    let captions: Vec<&Value> = decided.iter().map(|p| &p["caption"]).collect();
    assert_eq!(captions, vec![&json!("Ann B. Lee"), &json!("ann")]);
    assert_eq!(decided[0]["statements"][0]["edited_to"], "Ann B. Lee");
    assert_eq!(open(&api, &cid).await, vec![bob.clone()]);
    assert_eq!(open(&api, &other).await, vec![elsewhere]);

    undo(&api, done["decision"]["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(held(&api, &cid).await, before);
    let bad = [
        (json!({"action": "keep", "proposals": [{"id": "x"}]}), "action"),
        (json!({"action": "accept", "proposals": []}), "proposals"),
        (json!({"action": "accept", "proposals": [{"edits": {"1": 2}}]}), "id"),
    ];
    for (body, at) in bad {
        let (status, text) = api.send("POST", &format!("/api/cases/{cid}/ai/decisions"), Some(body)).await;
        assert_eq!(status, 422);
        assert!(text.contains(at), "{text}");
    }
    api.drop().await;
}

/// The refusal names what stands on the decision; once that is gone, the undo works.
#[tokio::test]
async fn ui014_undo_is_refused_once_something_was_built_on_it() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let run = ai_run(&api, &cid).await;
    let pid = propose(&api, &cid, &run, "Person", &[("name", "Ann Lee")]).await;
    let ann = entity_of(&pid).to_owned();
    let before = held(&api, &cid).await;
    let decision = accept(&api, &cid, &[&pid]).await;

    // A link to her.
    let account = api.write(&cid, "UserAccount", &[("username", "ann"), ("owner", &ann)], adapter("a")).await;
    assert_eq!(undo(&api, &decision).await.unwrap_err(), "ann links to Ann Lee since; take that back first");
    retract_all(&api, &account).await;

    // Another value of hers.
    let props: Props = [("birthDate", ["1980"])].into_iter().collect();
    let on = || WriteOptions { entity_id: Some(ann.clone()), ..WriteOptions::default() };
    run!(api, c => write_entity(c, &cid, "Person", &props, &Source::operator(), on())).unwrap();
    let why = undo(&api, &decision).await.unwrap_err();
    assert_eq!(why, "Ann Lee was given more since (birthDate “1980”); take that back first");
    let mut conn = api.owner.acquire().await.unwrap();
    let born: i64 = sqlx::query_scalar(
        "SELECT id FROM graph.statement WHERE entity_id = $1 AND prop = 'birthDate' AND retracted_at IS NULL",
    )
    .bind(&ann)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    run!(api, c => retract_statement(c, born, "operator", None)).unwrap();

    // A merge.
    let twin = api.write(&cid, "Person", &[("name", "A. Lee")], adapter("a")).await;
    let merged = run!(api, c => merge(c, &twin, &ann, "operator", "same", None)).unwrap();
    let why = undo(&api, &decision).await.unwrap_err();
    assert_eq!(why, "Ann Lee was merged into A. Lee since; undo that merge first");
    run!(api, c => undo_merge(c, &merged.log.id, "operator")).unwrap();

    // A note, a word on another case, a dossier.
    let note = "INSERT INTO core.note (id, case_id, entity_id, body_md) VALUES ('n', $1, $2, 'x')";
    sqlx::query(note).bind(&cid).bind(&ann).execute(&mut *conn).await.unwrap();
    let why = undo(&api, &decision).await.unwrap_err();
    assert_eq!(why, "a note was written about Ann Lee since; delete it first");
    sqlx::query("DELETE FROM core.note").execute(&mut *conn).await.unwrap();
    let word = "INSERT INTO graph.same_as (id, entity_a, entity_b, same, decided_at) \
                VALUES ('w', least($1, $2), greatest($1, $2), true, now())";
    sqlx::query(word).bind(&ann).bind(&twin).execute(&mut *conn).await.unwrap();
    assert!(undo(&api, &decision).await.unwrap_err().contains("in another case; withdraw that first"));
    sqlx::query("UPDATE graph.same_as SET withdrawn_at = now()").execute(&mut *conn).await.unwrap();
    sqlx::query("INSERT INTO core.dossier (id, case_id, title) VALUES ('d', $1, 'Who is Ann')")
        .bind(&cid)
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO core.dossier_block (dossier_id, id, position, block, placed_at) \
         VALUES ('d', 'b', 0, jsonb_build_object('kind', 'entity', 'entity', $1::text), now())",
    )
    .bind(&ann)
    .execute(&mut *conn)
    .await
    .unwrap();
    let why = undo(&api, &decision).await.unwrap_err();
    assert_eq!(why, "Ann Lee was put into the dossier “Who is Ann” since; take that block out first");
    sqlx::query("DELETE FROM core.dossier").execute(&mut *conn).await.unwrap();

    // Refused each time without a trace, and in the end it works. The rows made here stay.
    retract_all(&api, &twin).await;
    undo(&api, &decision).await.unwrap();
    assert_eq!(open(&api, &cid).await, vec![pid.clone()]);
    let own = |held: Value| -> Vec<String> {
        let rows = held.as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_owned());
        rows.filter(|r| r.contains(&ann) && !r.contains("merge undone")).collect()
    };
    assert_eq!(own(held(&api, &cid).await), own(before));

    // A value that was split off or taken back.
    let decision = accept(&api, &cid, &[&pid]).await;
    let name: i64 =
        sqlx::query_scalar("SELECT id FROM graph.statement WHERE entity_id = $1 AND ai_status = 'accepted'")
            .bind(&ann)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    run!(api, c => write_entity(c, &cid, "Person", &props, &Source::operator(), on())).unwrap();
    run!(api, c => split(c, &ann, &[name], "operator")).unwrap();
    assert!(undo(&api, &decision).await.unwrap_err().starts_with("“Ann Lee” of"));
    drop(conn);
    api.drop().await;
}

async fn retract_all(api: &Api, entity_id: &str) {
    let mut conn = api.owner.acquire().await.unwrap();
    let ids: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM graph.statement WHERE entity_id = $1 AND retracted_at IS NULL")
            .bind(entity_id)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    for id in ids {
        run!(api, c => retract_statement(c, id, "operator", None)).unwrap();
    }
}

/// What was in the graph before a decision, or was added to it by others, doesn't stop an undo.
#[tokio::test]
async fn ui014_undo_leaves_what_others_said() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let ann = api.write(&cid, "Person", &[("name", "Ann Lee")], adapter("a")).await;
    let run = ai_run(&api, &cid).await;
    let props: Props = [("email", ["ann@lee.example"])].into_iter().collect();
    let on = || WriteOptions { entity_id: Some(ann.clone()), ..WriteOptions::default() };
    run!(api, c => write_entity(c, &cid, "Person", &props, &ai(&run, None), on())).unwrap();
    let decision = accept(&api, &cid, &[&format!("{run}.{ann}")]).await;
    let twin = api.write(&cid, "UserAccount", &[("username", "ann"), ("owner", &ann)], adapter("a")).await;
    undo(&api, &decision).await.unwrap();
    assert_eq!(open(&api, &cid).await, vec![format!("{run}.{ann}")]);
    assert_eq!(merged_into(&api, &twin).await, None);

    // Merged for its email, which an adapter has found as well by now: they stay one.
    let older = api.write(&cid, "Person", &[("email", "ann@lee.example")], adapter("a")).await;
    let decision = accept(&api, &cid, &[&format!("{run}.{ann}")]).await;
    assert_eq!(merged_into(&api, &older).await, Some(ann.clone()));
    run!(api, c => write_entity(c, &cid, "Person", &props, &adapter("b"), on())).unwrap();
    assert_eq!(undo(&api, &decision).await.unwrap().unmerged, 0);
    assert_eq!(merged_into(&api, &older).await, Some(ann));
    api.drop().await;
}

/// Nothing rests on what was turned down, so a merge since doesn't stop it from waiting again.
#[tokio::test]
async fn ui014_a_rejection_is_undone_after_a_merge() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let ann = api.write(&cid, "Person", &[("name", "Ann Lee")], adapter("a")).await;
    let run = ai_run(&api, &cid).await;
    let props: Props = [("email", ["ann@lee.example"])].into_iter().collect();
    let on = WriteOptions { entity_id: Some(ann.clone()), ..WriteOptions::default() };
    run!(api, c => write_entity(c, &cid, "Person", &props, &ai(&run, None), on)).unwrap();
    let pid = format!("{run}.{ann}");
    let choices = all(&[&pid]);
    let decided = run!(api, c => decisions::decide(c, &cid, Action::Reject, &choices, "operator"));
    let twin = api.write(&cid, "Person", &[("name", "A. Lee")], adapter("a")).await;
    run!(api, c => merge(c, &twin, &ann, "operator", "same", None)).unwrap();
    undo(&api, &decided.unwrap().0.id).await.unwrap();
    assert_eq!(open(&api, &cid).await, vec![pid]);
    assert_eq!(merged_into(&api, &ann).await, Some(twin));
    api.drop().await;
}

/// Edits that come to a value the operator has stated already, by an import or by another edit.
#[tokio::test]
async fn ui014_an_edit_to_a_value_that_was_there() {
    let Some(api) = Api::new().await else { return };
    let cid = api.case().await;
    let file = stream(&[json!({"id": "p", "schema": "Person", "properties": {"name": ["Ann Lee"]}})]);
    let import = api.import(&cid, &file, None).await;
    let sha = import["evidence_sha256"].as_str().unwrap().to_owned();
    let mut conn = api.owner.acquire().await.unwrap();
    let ann: String = sqlx::query_scalar("SELECT id FROM graph.entity WHERE case_id = $1")
        .bind(&cid)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let on = || WriteOptions { entity_id: Some(ann.clone()), ..WriteOptions::default() };
    let mut choices = Vec::new();
    for (name, to) in
        [("Anne Lee", "Ann Lee"), ("Anna Lee", "Ann Lee"), ("Annie", "Ann B."), ("Anny", "Ann B.")]
    {
        let run = ai_run(&api, &cid).await;
        let props: Props = [("name", [name])].into_iter().collect();
        run!(api, c => write_entity(c, &cid, "Person", &props, &ai(&run, Some(&sha)), on())).unwrap();
        let id: i64 = sqlx::query_scalar("SELECT id FROM graph.statement WHERE run_id = $1")
            .bind(&run)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        choices.push(Choice {
            proposal_id: format!("{run}.{ann}"),
            statement_ids: None,
            edits: vec![(id, to.to_owned())],
        });
    }
    let before = held(&api, &cid).await;
    // In every order: the first two change what the import stated, the others make a value of their own.
    for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2]] {
        let mut made = Vec::new();
        for choice in &choices {
            let one = std::slice::from_ref(choice);
            made.push(
                run!(api, c => decisions::decide(c, &cid, Action::Accept, one, "operator")).unwrap().0.id,
            );
        }
        for i in order {
            undo(&api, &made[i]).await.unwrap();
        }
        assert_eq!(held(&api, &cid).await, before, "{order:?}");
    }
    // The operator says it too between two edits that come to it: undoing both leaves their word.
    let mut made = Vec::new();
    for i in [2, 3] {
        let one = std::slice::from_ref(&choices[i]);
        made.push(run!(api, c => decisions::decide(c, &cid, Action::Accept, one, "operator")).unwrap().0.id);
        if i == 2 {
            let props: Props = [("name", ["Ann B."])].into_iter().collect();
            let own = Source { evidence_sha256: Some(sha.clone()), ..Source::operator() };
            run!(api, c => write_entity(c, &cid, "Person", &props, &own, on())).unwrap();
        }
    }
    for id in &made {
        undo(&api, id).await.unwrap();
    }
    let own: i64 = sqlx::query_scalar(
        "SELECT id FROM graph.statement WHERE entity_id = $1 AND value = 'Ann B.' AND retracted_at IS NULL",
    )
    .bind(&ann)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    run!(api, c => retract_statement(c, own, "operator", None)).unwrap();
    // The import is undone meanwhile: what the edit had taken over from it goes with the edit.
    let one = std::slice::from_ref(&choices[0]);
    let id = run!(api, c => decisions::decide(c, &cid, Action::Accept, one, "operator")).unwrap().0.id;
    let import = import["id"].as_str().unwrap();
    run!(api, c => imports::undo(c, import, "operator")).unwrap();
    undo(&api, &id).await.unwrap();
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM graph.statement WHERE case_id = $1 AND retracted_at IS NULL AND ai_status IS NULL",
    )
    .bind(&cid)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(live, 0);
    drop(conn);
    api.drop().await;
}

/// A small generator (xorshift), so that a failing seed can be run again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(n).unwrap()).unwrap()
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

const NAMES: [&str; 4] = ["Ann Lee", "Bob Ray", "Northwind", "Ann B. Lee"];
const EMAILS: [&str; 3] = ["a@x.example", "b@x.example", "c@x.example"];

async fn random_entity(
    c: &mut PgConnection,
    dice: &mut Dice,
    cid: &str,
    source: &Source,
    known: &mut Vec<String>,
) {
    let schema = dice.pick(&["Person", "Company", "Company", "LegalEntity", "UserAccount", "Ownership"]);
    let mut props = Props::new();
    match schema {
        "UserAccount" | "Ownership" if known.is_empty() => return,
        "UserAccount" => {
            props.set("username", [format!("u{}", dice.roll(4))]);
            props.set("owner", [known[dice.roll(known.len())].clone()]);
        }
        "Ownership" => {
            props.set("owner", [known[dice.roll(known.len())].clone()]);
            props.set("asset", [known[dice.roll(known.len())].clone()]);
            props.set("role", [dice.pick(&NAMES).to_owned()]);
        }
        _ => {
            props.set("name", [dice.pick(&NAMES).to_owned()]);
            if dice.roll(2) == 0 {
                props.set("email", [dice.pick(&EMAILS).to_owned()]);
            }
            if dice.roll(3) == 0 {
                props.set("country", [dice.pick(&["fr", "no"]).to_owned()]);
            }
            if dice.roll(3) == 0 && schema != "Person" {
                props.set(
                    "leiCode",
                    [dice.pick(&["5493001KJTIIGC8Y1R12", "529900T8BM49AURSDO55"]).to_owned()],
                );
            }
        }
    }
    // Some entities get their values from more than one source.
    let mut entity_id = None;
    if schema != "Ownership" && !known.is_empty() && dice.roll(4) == 0 {
        entity_id = Some(known[dice.roll(known.len())].clone());
    }
    let made =
        write_entity(c, cid, schema, &props, source, WriteOptions { entity_id, ..WriteOptions::default() });
    match made.await {
        Ok(made) if !["UserAccount", "Ownership"].contains(&schema) => known.push(made.entity.id),
        Ok(_) | Err(GraphError::Refused { .. }) => {}
        Err(err) => panic!("{err}"),
    }
}

/// Undoing the decisions of a random case, the last one first, leaves it exactly as it was.
#[tokio::test]
async fn ui014_undo_restores_random_cases_exactly() {
    let Some(api) = Api::new().await else { return };
    let from: u64 = std::env::var("DECISIONS_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let count: u64 = std::env::var("DECISIONS_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(25);
    let (mut merged, mut decided, mut early) = (0, 0, 0);
    for seed in from..from + count {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let cid = api.case().await;
        let runs = [ai_run(&api, &cid).await, ai_run(&api, &cid).await];
        let mut known = Vec::new();
        for _ in 0..6 + dice.roll(14) {
            let source = match dice.roll(5) {
                0 => Source::operator(),
                1 => adapter("a"),
                n => ai(&runs[n % 2], None),
            };
            let mut tx = api.runtime.begin().await.unwrap();
            random_entity(&mut tx, &mut dice, &cid, &source, &mut known).await;
            tx.commit().await.unwrap();
        }
        let mut stack = Vec::new();
        loop {
            let mut conn = api.runtime.acquire().await.unwrap();
            let waiting = proposals::list_proposals(&mut conn, &cid, 500).await.unwrap();
            drop(conn);
            if waiting.is_empty() {
                break;
            }
            let before = held(&api, &cid).await;
            let action = if dice.roll(4) == 0 { Action::Reject } else { Action::Accept };
            let mut choices = Vec::new();
            for _ in 0..1 + dice.roll(3) {
                let p = &waiting[dice.roll(waiting.len())];
                let plain = p.statements.iter().find(|st| st.prop_type != "entity");
                let edits = match plain {
                    Some(st) if dice.roll(3) == 0 && st.prop == "name" => {
                        vec![(st.id, dice.pick(&NAMES).to_owned())]
                    }
                    _ => Vec::new(),
                };
                choices.push(Choice { proposal_id: p.id.clone(), statement_ids: None, edits });
            }
            match run!(api, c => decisions::decide(c, &cid, action, &choices, "operator")) {
                Ok((d, _)) => {
                    merged += d.merged;
                    stack.push((d.id, before));
                }
                // Only what links to somebody turned down is left.
                Err(GraphError::Refused { .. }) if dice.roll(3) == 0 => break,
                Err(GraphError::Refused { .. }) => {}
                Err(err) => panic!("{err}"),
            }
        }
        decided += stack.len();
        // Out of order: it works or is refused without a trace. What it leaves is checked for whether the
        // graph still holds together, not against a copy.
        if dice.roll(2) == 0 && !stack.is_empty() {
            let now = held(&api, &cid).await;
            let i = dice.roll(stack.len());
            if undo(&api, &stack[i].0).await.is_err() {
                assert_eq!(held(&api, &cid).await, now, "seed {seed}");
            } else {
                early += 1;
                no_loose_ends(&api, &cid, seed).await;
                continue;
            }
        }
        while let Some((id, before)) = stack.pop() {
            undo(&api, &id).await.unwrap();
            assert_eq!(held(&api, &cid).await, before, "seed {seed}");
            no_loose_ends(&api, &cid, seed).await;
        }
    }
    assert!(merged > 0 && decided > 0 && early > 0, "{merged} {decided} {early}");
    api.drop().await;
}

/// No edge ends at an entity the graph doesn't show.
async fn no_loose_ends(api: &Api, case_id: &str, seed: u64) {
    let mut conn = api.runtime.acquire().await.unwrap();
    let ends: Vec<String> = sqlx::query_scalar(
        "SELECT source_id FROM graph.edge WHERE case_id = $1 UNION SELECT target_id FROM graph.edge WHERE case_id = $1",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let ends = ends.into_iter().collect();
    // Adapters can link to what is only proposed; the generator's do, so those are left out.
    let proposed: Vec<String> = sqlx::query_scalar(
        "SELECT value FROM graph.statement WHERE case_id = $1 AND prop_type = 'entity' AND ai_status IS NULL",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let shown = proposals::live_entities(&mut conn, &ends).await.unwrap();
    let loose: Vec<&String> = ends.iter().filter(|e| !shown.contains(*e) && !proposed.contains(e)).collect();
    assert_eq!(loose, Vec::<&String>::new(), "seed {seed}");
    assert!(list_suggestions(&mut conn, case_id, 500).await.is_ok());
}
