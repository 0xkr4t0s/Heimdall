//! CORE-017 on the same case as the exports: a dossier shows the case as it is, says what changed, and
//! its export holds what its blocks show and nothing else.

use pretty_assertions::assert_eq;

use super::*;

impl Env {
    async fn call(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn dossier(&self, blocks: Value) -> Value {
        let body = json!({"title": "For the insurer", "blocks": blocks});
        let (status, made) = self.call("POST", &format!("cases/{}/dossiers", self.case_id), &body).await;
        assert_eq!(status, 201, "{made}");
        check(&json!({"$ref": "#/components/schemas/DossierOut"}), &made, "dossier");
        made
    }

    async fn live(&self, dossier: &Value) -> Vec<Value> {
        let (status, live) =
            self.call("GET", &format!("dossiers/{}/live", dossier["id"].as_str().unwrap()), &json!({})).await;
        assert_eq!(status, 200, "{live}");
        check(&json!({"$ref": "#/components/schemas/DossierLive"}), &live, "live");
        live["blocks"].as_array().unwrap().clone()
    }

    async fn frozen(&self, dossier: &Value, body: Value) -> Exported {
        let path = format!("dossiers/{}/export", dossier["id"].as_str().unwrap());
        let (status, answer) = self.call("POST", &path, &body).await;
        assert_eq!(status, 202, "{answer}");
        self.finish().await
    }

    /// Runs the export that is queued.
    async fn finish(&self) -> Exported {
        let runs = self.queued.take();
        assert_eq!(runs.len(), 1);
        let ended = execute_run(&self.deps, &runs[0].run_id).await.unwrap();
        let (_, list) = self.send("GET", &format!("{}/exports", self.case_id), &json!({})).await;
        assert_eq!(ended, "succeeded", "{}", list[0]);
        check_schema(&json!({"$ref": "#/components/schemas/ExportOut"}), &list[0], "export");
        let blob = |key: &str| self.deps.store.path(list[0]["result"][key].as_str().unwrap()).unwrap();
        Exported::read(&blob("zip_sha256"), &blob("report_sha256"), list[0].clone())
    }

    async fn add(&self, id: &str, schema: &str, prop: &str, value: &str) {
        let props: Props = [(prop, [value])].into_iter().collect();
        let options =
            WriteOptions { entity_id: Some(id.to_owned()), resolve: false, ..WriteOptions::default() };
        let mut tx = self.deps.db.begin().await.unwrap();
        write_entity(&mut tx, &self.case_id, schema, &props, &Source::operator(), options).await.unwrap();
        tx.commit().await.unwrap();
    }
}

/// [`check_schema`] with lists, numbers and blocks of several kinds. A schema of another crate is its
/// own tests' matter.
fn check(schema: &Value, value: &Value, at: &str) {
    if let Some(name) = schema["$ref"].as_str() {
        let name = name.rsplit('/').next().unwrap();
        return match openapi()["components"]["schemas"].get(name) {
            Some(schema) => check(schema, value, at),
            None => assert!(
                ["ExploreSet", "ExploreSort", "ExploreChainsIn", "MediaTimeline"].contains(&name),
                "{at}: {name}"
            ),
        };
    }
    if let Some(mapping) = schema["discriminator"]["mapping"].as_object() {
        let kind = value["kind"].as_str().unwrap();
        return check(&json!({"$ref": mapping[kind]}), value, &format!("{at}<{kind}>"));
    }
    if let Some(any) = schema["anyOf"].as_array() {
        let wanted = any.iter().find(|s| (s["type"] == "null") == value.is_null()).unwrap();
        return check(wanted, value, at);
    }
    match schema["type"].as_str().unwrap() {
        "array" => {
            for (n, item) in value.as_array().unwrap_or_else(|| panic!("{at}: {value}")).iter().enumerate() {
                check(&schema["items"], item, &format!("{at}.{n}"));
            }
        }
        "number" => assert!(value.is_number(), "{at}: {value}"),
        "object" if schema["additionalProperties"] == true => assert!(value.is_object(), "{at}: {value}"),
        "object" => {
            let fields = value.as_object().unwrap_or_else(|| panic!("{at}: {value}"));
            for name in schema["required"].as_array().into_iter().flatten() {
                assert!(fields.contains_key(name.as_str().unwrap()), "{at}: no {name}");
            }
            for (name, field) in fields {
                let documented = schema["properties"].get(name);
                let documented = documented.unwrap_or_else(|| panic!("{at}: {name} is not documented"));
                check(documented, field, &format!("{at}.{name}"));
            }
        }
        _ => check_schema(schema, value, at),
    }
}

fn people() -> Value {
    json!({"find": {"where": [{"type": {"is": ["Person"]}}]}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_the_export_holds_what_the_blocks_show_and_nothing_else() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    // Shown by the table without this, and by no other block.
    env.add(&w.ada, "Person", "email", "hidden@example.org").await;
    let quay = env
        .state("Address", &[("full", "Quay 4"), ("latitude", "48.8584"), ("longitude", "2.2945")], {
            let mut source = Source::operator();
            source.evidence_sha256 = Some(w.page.clone());
            source
        })
        .await;
    env.add(&quay, "Address", "postalCode", "HIDDEN-75007").await;
    let blocks = json!([
        {"kind": "text", "text": "# What <happened>\nThe **quay** burned.\n\n- first\n- second"},
        {"kind": "set", "heading": "Who", "set": {"ids": [w.ada]}, "columns": ["position"]},
        {"kind": "entity", "entity": w.company},
        {"kind": "map", "heading": "Where", "set": {"ids": [quay, w.secret]}},
        {"kind": "evidence", "sha256": w.photo, "caption": "The quay <at> dawn"},
        {"kind": "timeline", "heading": "When", "media": [w.photo]},
    ]);
    let dossier = env.dossier(blocks).await;
    let export = env.frozen(&dossier, json!({})).await;

    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(export.evidence(), [w.photo.as_str()], "only the evidence block's file");
    let html = &export.html;
    for text in [
        "<h1>For the insurer</h1>",
        "What &lt;happened&gt;</h2>",
        "The <b>quay</b> burned.",
        "<li dir=\"auto\">second</li>",
        "Ada &lt;script&gt;",
        "Accepted Role",
        "AI (claude-test), accepted by the operator",
        "Quay Holdings",
        "48.8584, 2.2945",
        "The quay &lt;at&gt; dawn",
        "Saved by Heimdall",
        "<svg class=\"map\"",
        "class=\"land\"><path",
    ] {
        assert!(html.contains(text), "{text}");
    }
    assert!(!html.contains("<script"));
    let order = ["What &lt;happened", ">Who<", ">Where<", "at&gt; dawn", ">When<", "id=\"evidence\""];
    let places: Vec<usize> = order.iter().map(|text| html.find(text).unwrap()).collect();
    assert!(places.is_sorted(), "the operator's order: {places:?}");
    for link in html.split("href=\"#").skip(1).map(|t| t.split('"').next().unwrap()) {
        assert!(html.contains(&format!("id=\"{link}\"")), "{link} leads nowhere");
    }

    // Nothing of the case that no block shows is in any file, by name or by id.
    let all = export.all_text();
    for text in [
        "hidden@example.org",
        "HIDDEN-75007",
        "Private Informant",
        "private",
        "Proposed Role",
        "Case note",
        "About the informant",
        "unrelated.txt",
        "page.html",
        "Same <i>railing",
        &w.secret,
        &w.location,
        &w.unrelated,
        &w.note,
    ] {
        assert!(!all.contains(text), "{text}");
    }
    let lines: Vec<Value> =
        export.text("graph.ftm.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let line = |id: &str| lines.iter().find(|l| l["id"] == *id).unwrap();
    assert_eq!(lines.len(), 3);
    assert_eq!(line(&w.ada)["properties"], json!({"name": [HOSTILE], "position": ["Accepted Role"]}));
    let place = line(&quay)["properties"].as_object().unwrap();
    assert!(place.contains_key("latitude") && !place.contains_key("postalCode"), "{place:?}");
    // What the values rest on is named by hash with the reason, as in every export.
    let left_out = export.manifest["left_out"].as_array().unwrap();
    assert!(left_out.contains(&json!({"sha256": w.page, "why": "not chosen for this export"})));
    assert!(left_out.contains(&json!({"sha256": w.deleted, "why": "deleted from the case"})));

    let manifest = &export.manifest;
    assert_eq!(manifest["selection"], json!({"entities": "shown", "evidence": "shown", "notes": "none"}));
    assert_eq!(manifest["dossier"]["id"], dossier["id"]);
    assert_eq!(manifest["dossier"]["blocks"][1]["entities"], json!([w.ada]));
    assert_eq!(manifest["dossier"]["blocks"][3]["entities"], json!([quay]));
    assert_eq!(export.listed["result"]["dossier_id"], dossier["id"]);
    assert_eq!(export.listed["dossier_id"], dossier["id"]);
    assert_eq!(export.listed["result"]["entities"], 3);

    // With what the values rest on.
    let cited = env.frozen(&dossier, json!({"evidence": "cited"})).await;
    assert_eq!(verify(&cited.zip, &[]).0, 0);
    let mut both = vec![w.photo.as_str(), w.page.as_str()];
    both.sort_unstable();
    let mut held = cited.evidence();
    held.sort_unstable();
    assert_eq!(held, both);
    assert!(!cited.all_text().contains("Private Informant"));

    let (_, list) = env.call("GET", &format!("cases/{}/dossiers", env.case_id), &json!({})).await;
    check(&json!({"type": "array", "items": {"$ref": "#/components/schemas/DossierListed"}}), &list, "list");
    assert_eq!(list[0]["blocks"], 6);
    assert!(list[0]["exported_at"].is_string());
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_a_chain_is_searched_today_and_gives_away_only_its_links() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let page = || Source { evidence_sha256: Some(w.page.clone()), ..Source::operator() };
    let cy = env.state("Person", &[("name", "Cy"), ("position", "HIDDEN-pilot")], Source::operator()).await;
    let dee = env.state("Company", &[("name", "Dee Ltd"), ("email", "office@dee.example")], page()).await;
    let eve = env.state("Person", &[("name", "Eve"), ("email", "office@dee.example")], page()).await;
    env.add(&eve, "Person", "email", "hidden@example.org").await;
    let third = env.state("Person", &[("name", "Hidden Third")], Source::operator()).await;
    let role = [("director", cy.as_str()), ("organization", dee.as_str()), ("role", "Chair")];
    let role = env.state("Directorship", &role, page()).await;
    env.add(&role, "Directorship", "director", &third).await;

    let chains = json!({"from": {"ids": [cy]}, "to": {"ids": [eve]}});
    let dossier = env
        .dossier(json!([
            {"kind": "chain", "heading": "How they know each other", "chains": chains},
            {"kind": "chain", "chains": {"from": {"ids": [cy]}, "to": {"ids": [w.ada]}, "max_links": 2}},
        ]))
        .await;
    let live = env.live(&dossier).await;
    let now = &live[0]["now"];
    assert_eq!((&now["total"], &now["searched"], &now["cut_short"]), (&json!(1), &json!(2), &json!(false)));
    let chain = &now["chains"][0];
    let names: Vec<&str> =
        chain["things"].as_array().unwrap().iter().map(|t| t["caption"].as_str().unwrap()).collect();
    assert_eq!(names, ["Cy", "Dee Ltd", "Eve"]);
    assert_eq!(
        (&chain["links"][0][0]["relation"], &chain["links"][0][0]["forward"]),
        (&json!(role), &json!(true))
    );
    assert_eq!(chain["links"][0][0]["props"][0]["values"][0]["text"], "Chair");
    assert_eq!(chain["links"][1][0]["values"], json!(["office@dee.example"]));
    assert_eq!(chain["links"][1][0]["sources"][0]["evidence_sha256"], json!(w.page));
    assert_eq!(live[1]["now"]["chains"], json!([]));

    let export = env.frozen(&dossier, json!({})).await;
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    for text in
        ["How they know each other", "Dee Ltd", "Chair", "office@dee.example", "No chain of up to 2 links"]
    {
        assert!(export.html.contains(text), "{text}");
    }
    let all = export.all_text();
    for text in ["HIDDEN-pilot", "hidden@example.org", "Hidden Third", &third, &w.ada] {
        assert!(!all.contains(text), "{text}");
    }
    let lines: Vec<Value> =
        export.text("graph.ftm.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 4);
    let line = |id: &str| &lines.iter().find(|l| l["id"] == *id).unwrap()["properties"];
    assert_eq!(line(&role), &json!({"director": [cy], "organization": [dee], "role": ["Chair"]}));
    assert_eq!(line(&eve), &json!({"name": ["Eve"], "email": ["office@dee.example"]}));
    let shown = export.manifest["dossier"]["blocks"][0]["entities"].as_array().unwrap();
    assert!(shown.len() == 4 && shown.contains(&json!(role)), "{shown:?}");
    let left_out = export.manifest["left_out"].as_array().unwrap();
    assert!(left_out.contains(&json!({"sha256": w.page, "why": "not chosen for this export"})));

    // Another value of the relationship, and a shorter way.
    env.add(&role, "Directorship", "role", "Treasurer").await;
    let live = env.live(&dossier).await;
    assert_eq!(
        live[0]["changes"],
        json!([{"label": "Cy, Dee Ltd: Role", "added": ["Treasurer"], "removed": [], "more": false}])
    );
    env.state("Family", &[("person", cy.as_str()), ("relative", eve.as_str())], Source::operator()).await;
    let live = env.live(&dossier).await;
    let changes = live[0]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "one way came and one went: {changes:?}");
    assert!(changes.iter().all(|change| change["label"] == "Cy to Eve"));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_a_confirmed_location_brings_its_bundle() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let dossier = env.dossier(json!([{"kind": "entity", "entity": w.location}])).await;
    let live = env.live(&dossier).await;
    assert_eq!(live[0]["now"]["location"]["bundles"][0]["note"], "Same <i>railing</i> and kiosk");
    let export = env.frozen(&dossier, json!({})).await;
    let (code, text) = verify(&export.zip, &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(export.manifest["bundles"].as_array().unwrap().len(), 1);
    assert!(
        export.evidence().contains(&w.photo.as_str()) && export.evidence().contains(&w.reference.as_str())
    );
    assert!(export.html.contains("The kerb differs") && export.html.contains("48.8584, 2.2945 ± 15"));
    assert!(!export.all_text().contains("Private Informant"));
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_a_block_shows_today_and_says_what_changed_since() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let dossier = env
        .dossier(json!([
            {"kind": "text", "text": "Hello"},
            {"kind": "entity", "entity": w.company},
            {"kind": "set", "set": people(), "columns": ["position"]},
            {"kind": "map", "set": people()},
            {"kind": "timeline"},
        ]))
        .await;
    let id = dossier["id"].as_str().unwrap().to_owned();
    let live = env.live(&dossier).await;
    assert_eq!(live.len(), 4, "text shows nothing of the case");
    assert!(live.iter().all(|b| b["changes"] == json!([]) && b["problem"].is_null()), "{live:?}");
    assert_eq!(live[1]["now"]["total"], 2);

    env.add(&w.company, "Company", "registrationNumber", "HRB 1").await;
    env.state("Person", &[("name", "Cy")], Source::operator()).await;
    let live = env.live(&dossier).await;
    assert_eq!(
        live[0]["changes"],
        json!([{"label": "Registration number", "added": ["HRB 1"], "removed": [], "more": false}])
    );
    let labels: Vec<&str> =
        live[1]["changes"].as_array().unwrap().iter().map(|c| c["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Entities in the set", "Cy"]);
    assert_eq!(live[2]["changes"], json!([]));

    // Seen: the company's change is known from now on, the set's isn't. The document didn't change.
    let block = live[0]["id"].as_str().unwrap();
    let (status, seen) = env.call("POST", &format!("dossiers/{id}/blocks/{block}/seen"), &json!({})).await;
    assert_eq!((status, &seen["changes"]), (200, &json!([])), "{seen}");
    let live = env.live(&dossier).await;
    assert_eq!((&live[0]["changes"], live[1]["changes"].as_array().unwrap().len()), (&json!([]), 2));

    // Moving a block or naming it keeps what it is compared with; another column starts anew.
    let save =
        |revision: i64, blocks: &Value| json!({"revision": revision, "title": "New", "blocks": blocks});
    let mut saved = dossier["blocks"].clone();
    saved.as_array_mut().unwrap().swap(1, 2);
    saved[1]["heading"] = json!("Everyone");
    let (status, answer) = env.call("PUT", &format!("dossiers/{id}"), &save(1, &saved)).await;
    assert_eq!((status, &answer["revision"], &answer["title"]), (200, &json!(2), &json!("New")), "{answer}");
    assert_eq!(answer["blocks"], saved);
    let live = env.live(&dossier).await;
    assert_eq!((&live[0]["kind"], live[0]["changes"].as_array().unwrap().len()), (&json!("set"), 2));
    saved[1]["columns"] = json!(["name"]);
    let (status, _) = env.call("PUT", &format!("dossiers/{id}"), &save(2, &saved)).await;
    assert_eq!(status, 200);
    assert_eq!(env.live(&dossier).await[0]["changes"], json!([]));

    // Another tab still has revision 1. The same document again writes nothing.
    let (status, problem) = env.call("PUT", &format!("dossiers/{id}"), &save(1, &saved)).await;
    assert_eq!(status, 409, "{problem}");
    let (_, again) = env.call("PUT", &format!("dossiers/{id}"), &save(3, &saved)).await;
    assert_eq!(again["revision"], 3);

    // One block alone.
    let (_, one) = env.call("GET", &format!("dossiers/{id}/live?block={block}"), &json!({})).await;
    assert_eq!(one["blocks"].as_array().unwrap().len(), 1);

    let (status, _) = env.call("DELETE", &format!("dossiers/{id}"), &json!({})).await;
    assert_eq!(status, 204);
    assert_eq!(env.call("GET", &format!("dossiers/{id}"), &json!({})).await.0, 404);
    let logged: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM core.audit_log WHERE subject_type = 'dossier' AND subject_id = $1 ORDER BY id",
    )
    .bind(&id)
    .fetch_all(env.deps.db.pool())
    .await
    .unwrap();
    assert_eq!(logged, ["dossier.create", "dossier.update", "dossier.update", "dossier.delete"]);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_a_block_that_cant_be_shown_stops_the_export_and_no_other_block() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let new = format!("cases/{}/dossiers", env.case_id);
    for (block, field) in [
        (json!({"kind": "entity", "entity": "nobody"}), json!(["body", "blocks", 1, "entity"])),
        (
            json!({"kind": "entity", "entity": w.ada, "props": ["nope"]}),
            json!(["body", "blocks", 1, "props", 0]),
        ),
        (json!({"kind": "evidence", "sha256": w.deleted}), json!(["body", "blocks", 1, "sha256"])),
        (json!({"kind": "evidence", "sha256": "b".repeat(64)}), json!(["body", "blocks", 1, "sha256"])),
        (json!({"kind": "timeline", "media": [w.page]}), json!(["body", "blocks", 1, "media"])),
        (
            json!({"kind": "set", "set": people(), "columns": ["nope"]}),
            json!(["body", "blocks", 1, "columns", 0]),
        ),
        (json!({"kind": "set", "set": {"saved": "nope"}}), json!(["body", "blocks", 1, "set", "saved"])),
        (
            json!({"kind": "map", "set": {"find": {"where": [{"type": {"is": ["Nope"]}}]}}}),
            json!(["body", "blocks", 1, "set", "find", "where", 0, "type", "is", 0]),
        ),
        (json!({"kind": "graph"}), json!(["body", "blocks", 1, "kind"])),
        (
            json!({"kind": "chain", "chains": {"from": {"ids": []}, "max_links": 9}}),
            json!(["body", "blocks", 1, "chains", "max_links"]),
        ),
        (
            json!({"kind": "chain", "chains": {"from": {"ids": []}, "to": {"saved": "nope"}}}),
            json!(["body", "blocks", 1, "chains", "to", "saved"]),
        ),
    ] {
        let body = json!({"title": "T", "blocks": [{"kind": "text", "text": ""}, block]});
        let (status, problem) = env.call("POST", &new, &body).await;
        assert_eq!((status, &problem["errors"][0]["loc"]), (422, &field), "{block}: {problem}");
    }
    for body in [json!({"title": " "}), json!({"blocks": []}), json!({"title": "T", "by": 1}), json!([])] {
        assert_eq!(env.call("POST", &new, &body).await.0, 422, "{body}");
    }
    assert_eq!(env.call("POST", "cases/nowhere/dossiers", &json!({"title": "T"})).await.0, 404);
    assert_eq!(env.call("GET", "cases/nowhere/dossiers", &json!({})).await.0, 404);

    // A dossier goes out by its own route only, and an empty one doesn't.
    let (status, problem) =
        env.send("POST", &format!("{}/export", env.case_id), &json!({"dossier": {"id": "x"}})).await;
    assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["body", "dossier"])));
    let empty = env.dossier(json!([])).await;
    let export = |dossier: &Value| format!("dossiers/{}/export", dossier["id"].as_str().unwrap());
    assert_eq!(env.call("POST", &export(&empty), &json!({})).await.0, 422);
    assert_eq!(env.call("POST", &export(&empty), &json!({"evidence": "all"})).await.0, 422);

    // A file is deleted after its block was put in.
    let dossier = env
        .dossier(json!([{"kind": "evidence", "sha256": w.page}, {"kind": "entity", "entity": w.ada}]))
        .await;
    let mut tx = env.deps.db.begin().await.unwrap();
    tombstone_delete(&mut tx, &env.deps.store, &w.page, &env.case_id, "not needed").await.unwrap();
    tx.commit().await.unwrap();
    let live = env.live(&dossier).await;
    assert_eq!(live[0]["problem"], "this file was deleted from the case");
    assert_eq!(live[0]["changes"][0]["label"], "Can't be shown");
    assert_eq!(live[1]["now"]["schema"], "Person");
    let (status, problem) = env.call("POST", &export(&dossier), &json!({})).await;
    assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["blocks", 0])), "{problem}");
    // It can still be saved, with the broken block in it.
    let mut blocks = dossier["blocks"].clone();
    blocks.as_array_mut().unwrap().push(json!({"kind": "text", "text": "More"}));
    let body = json!({"revision": 1, "title": "T", "blocks": blocks});
    let (status, saved) =
        env.call("PUT", &format!("dossiers/{}", dossier["id"].as_str().unwrap()), &body).await;
    assert_eq!(status, 200, "{saved}");
    assert!(env.queued.take().is_empty());
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_the_export_is_of_the_document_that_was_there_when_it_was_asked_for() {
    let Some(env) = env(None).await else { return };
    let dossier = env.dossier(json!([{"kind": "text", "text": "First words"}])).await;
    let id = dossier["id"].as_str().unwrap();
    assert_eq!(env.call("POST", &format!("dossiers/{id}/export"), &json!({})).await.0, 202);
    let body = json!({"revision": 1, "title": "Later", "blocks": [{"kind": "text", "text": "Second words"}]});
    assert_eq!(env.call("PUT", &format!("dossiers/{id}"), &body).await.0, 200);
    let export = env.finish().await;
    assert!(export.html.contains("First words") && !export.html.contains("Second words"));
    assert_eq!(export.manifest["dossier"]["revision"], 1);
    assert_eq!(verify(&export.zip, &[]).0, 0);
    env.db.drop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn core017_a_merge_is_shown_as_one_entity_and_another_case_is_never_shown() {
    let Some(env) = env(None).await else { return };
    let w = world(&env).await;
    let twin =
        env.state("Person", &[("name", "Ada Twin"), ("email", "twin@example.org")], Source::operator()).await;
    let dossier = env.dossier(json!([{"kind": "entity", "entity": twin}])).await;
    let mut tx = env.deps.db.begin().await.unwrap();
    sqlx::query("UPDATE graph.entity SET merged_into = $1 WHERE id = $2")
        .bind(&w.ada)
        .bind(&twin)
        .execute(&mut *tx)
        .await
        .unwrap();
    let other = heimdall_cases::service::create_case(&mut tx, "Other", "", &[], "hosted").await.unwrap();
    tx.commit().await.unwrap();
    let live = env.live(&dossier).await;
    assert_eq!(live[0]["now"]["id"], json!(w.ada));
    let props = live[0]["now"]["props"].to_string();
    assert!(props.contains("twin@example.org") && props.contains("Accepted Role"), "{props}");

    let new = format!("cases/{}/dossiers", other.id);
    let body = json!({"title": "T", "blocks": [{"kind": "entity", "entity": w.ada}]});
    assert_eq!(env.call("POST", &new, &body).await.0, 422);
    let body =
        json!({"title": "T", "blocks": [{"kind": "set", "set": {"ids": [w.ada]}}, {"kind": "timeline"}]});
    let (status, made) = env.call("POST", &new, &body).await;
    assert_eq!(status, 201, "{made}");
    let live = env.live(&made).await;
    assert_eq!((&live[0]["now"]["total"], &live[1]["now"]["total"]), (&json!(0), &json!(0)));
    // A case goes with its dossiers.
    let mut tx = env.deps.db.begin().await.unwrap();
    heimdall_cases::service::delete_case(&mut tx, &other.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        env.call("GET", &format!("dossiers/{}", made["id"].as_str().unwrap()), &json!({})).await.0,
        404
    );
    env.db.drop().await;
}
