//! Entity streams (GRAPH-008): export and import through the routes, held to a stream the
//! FollowTheMoney library wrote with every schema it ships (`tests/fixtures/stream/`).
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::extract::FromRef;
use axum::http::Request;
use heimdall_core::canonical::sha256_hex;
use heimdall_ftm::Props;
use heimdall_graph::routes::{EvidenceFiles, router, stream_router};
use heimdall_graph::service::{Source, WriteOptions, write_entity};
use heimdall_graph::stream::{Vocabulary, export_selected};
use heimdall_store::testing::TestDatabase;
use heimdall_store::{Database, sqlx};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tower::ServiceExt;

const EVERY_SCHEMA: &str = include_str!("fixtures/stream/every_schema.jsonl");

#[derive(Clone)]
struct State {
    db: Database,
    files: EvidenceFiles,
}

impl FromRef<State> for Database {
    fn from_ref(state: &State) -> Self {
        state.db.clone()
    }
}

impl FromRef<State> for EvidenceFiles {
    fn from_ref(state: &State) -> Self {
        state.files.clone()
    }
}

struct Api {
    app: Router,
    db: TestDatabase,
    dir: PathBuf,
}

impl Api {
    async fn new() -> Option<Self> {
        let db = TestDatabase::migrated().await?;
        let dir = std::env::temp_dir().join(format!("heimdall-stream-{}", heimdall_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.clone();
        let files = EvidenceFiles::new(move |sha256| File::open(from.join(sha256)));
        let app = Router::new()
            .nest("/api", router::<State>().merge(stream_router::<State>()))
            .with_state(State { db: db.runtime(), files });
        Some(Self { app, db, dir })
    }

    async fn drop(self) {
        std::fs::remove_dir_all(&self.dir).unwrap();
        self.db.drop().await;
    }

    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, String) {
        let req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string()))).unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status().as_u16();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn case(&self) -> String {
        let id = heimdall_core::new_id();
        let mut conn = self.db.owner().acquire().await.unwrap();
        sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Streams')"#)
            .bind(&id)
            .execute(&mut *conn)
            .await
            .unwrap();
        id
    }

    /// The text as an evidence item of the case; returns its hash.
    async fn evidence(&self, case_id: &str, text: &str) -> String {
        let sha256 = sha256_hex(text);
        std::fs::write(self.dir.join(&sha256), text).unwrap();
        let mut conn = self.db.owner().acquire().await.unwrap();
        sqlx::query(
            "INSERT INTO evidence.item (sha256, case_id, size, mime, captured_at, origin, archive_urls) \
             VALUES ($1, $2, $3, 'text/plain', now(), 'upload', '{}')",
        )
        .bind(&sha256)
        .bind(case_id)
        .bind(i64::try_from(text.len()).unwrap())
        .execute(&mut *conn)
        .await
        .unwrap();
        sha256
    }

    async fn try_import(&self, case_id: &str, sha256: &str, source: Option<&str>) -> (u16, Value) {
        let body = json!({"evidence_sha256": sha256, "source": source});
        let (status, text) =
            self.send("POST", &format!("/api/cases/{case_id}/graph/import"), Some(body)).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    async fn import(&self, case_id: &str, text: &str, source: Option<&str>) -> Value {
        let sha256 = self.evidence(case_id, text).await;
        let (status, report) = self.try_import(case_id, &sha256, source).await;
        assert_eq!(status, 200, "{report}");
        report
    }

    async fn export(&self, case_id: &str, query: &str) -> String {
        let (status, text) =
            self.send("GET", &format!("/api/cases/{case_id}/graph/export{query}"), None).await;
        assert_eq!(status, 200, "{text}");
        text
    }

    async fn exported(&self, case_id: &str, query: &str) -> Vec<Value> {
        lines(&self.export(case_id, query).await)
    }

    async fn write(&self, case_id: &str, schema: &str, props: &[(&str, &str)], source: Source) -> String {
        let props: Props = props.iter().map(|(p, v)| (*p, [*v])).collect();
        let mut tx = self.db.runtime().begin().await.unwrap();
        let w = write_entity(&mut tx, case_id, schema, &props, &source, WriteOptions::default());
        let id = w.await.unwrap().entity.id;
        tx.commit().await.unwrap();
        id
    }
}

fn lines(text: &str) -> Vec<Value> {
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn stream(entities: &[Value]) -> String {
    entities.iter().map(|e| format!("{e}\n")).collect()
}

fn counts(report: &Value) -> [i64; 5] {
    ["created", "updated", "unchanged", "skipped", "problems_total"].map(|k| report[k].as_i64().unwrap())
}

fn messages(report: &Value) -> Vec<String> {
    let problems = report["problems"].as_array().unwrap().iter();
    problems.map(|p| format!("{} {}", p["line"], p["message"].as_str().unwrap())).collect()
}

fn by_caption(entities: &[Value]) -> BTreeMap<&str, &Value> {
    entities.iter().map(|e| (e["caption"].as_str().unwrap(), e)).collect()
}

/// `{schema: {property: values}}` with references as the schema they lead to.
fn shape(entities: &[Value]) -> BTreeMap<String, BTreeMap<String, BTreeSet<String>>> {
    let schema_of: BTreeMap<&str, &str> =
        entities.iter().map(|e| (e["id"].as_str().unwrap(), e["schema"].as_str().unwrap())).collect();
    let mut out = BTreeMap::new();
    for e in entities {
        let mut props = BTreeMap::new();
        for (prop, values) in e["properties"].as_object().unwrap() {
            let values = values.as_array().unwrap().iter().map(|v| {
                let v = v.as_str().unwrap();
                schema_of.get(v).map_or_else(|| v.to_owned(), |s| format!("-> {s}"))
            });
            props.insert(prop.clone(), values.collect());
        }
        assert!(out.insert(e["schema"].as_str().unwrap().to_owned(), props).is_none());
    }
    out
}

#[tokio::test]
async fn graph008_every_ftm_schema_comes_in_and_goes_out_as_the_library_wrote_it() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let theirs = lines(EVERY_SCHEMA);
    let ftm = heimdall_ftm::model().schemata().filter(|s| !s.is_abstract && !s.name.starts_with("Hd"));
    assert_eq!(theirs.len(), ftm.count());
    let report = api.import(&case, EVERY_SCHEMA, None).await;
    assert_eq!(messages(&report), Vec::<String>::new());
    assert_eq!(counts(&report), [i64::try_from(theirs.len()).unwrap(), 0, 0, 0, 0]);
    let ours = api.exported(&case, "").await;
    assert_eq!(shape(&ours), shape(&theirs));
    // Nothing in it is Heimdall's own, so the standard vocabulary holds it all.
    assert_eq!(api.export(&case, "?vocabulary=ftm").await, api.export(&case, "").await);
    // And it comes back the same from another case.
    let other = api.case().await;
    let report = api.import(&other, &stream(&ours), None).await;
    assert_eq!(counts(&report), [i64::try_from(theirs.len()).unwrap(), 0, 0, 0, 0]);
    assert_eq!(shape(&api.exported(&other, "").await), shape(&theirs));
    api.drop().await;
}

#[tokio::test]
async fn graph008_imported_statements_are_the_operators_and_cite_the_file() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let text = stream(&[
        // The relationship comes before both its ends.
        json!({"id": "own", "schema": "Ownership", "properties": {"owner": ["p"], "asset": ["c"], "percentage": ["51"]}}),
        json!({"id": "p", "schema": "Person", "properties": {"name": ["Ada Example"], "birthDate": ["1970-01-02"]}}),
        json!({"id": "c", "schema": "Company", "properties": {"name": ["Example Ltd"], "jurisdiction": ["gb"], "registrationNumber": ["00445790"]}}),
    ]);
    let report = api.import(&case, &text, None).await;
    assert_eq!(counts(&report), [3, 0, 0, 0, 0]);
    assert_eq!((&report["lines"], &report["statements"]), (&json!(3), &json!(8)));
    let sha256 = report["evidence_sha256"].as_str().unwrap();
    let mut conn = api.db.owner().acquire().await.unwrap();
    let sources: Vec<(String, Option<String>, f32, i64)> = sqlx::query_as(
        "SELECT origin, evidence_sha256, confidence, count(*) FROM graph.statement GROUP BY 1, 2, 3",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(sources, vec![("operator".to_owned(), Some(sha256.to_owned()), 1.0, 8)]);
    // The company has the id its strong identifier gives it, so the operator's own entry lands on it.
    let company = [("name", "Example Limited"), ("jurisdiction", "gb"), ("registrationNumber", "00445790")];
    let typed = api.write(&case, "Company", &company, Source::operator()).await;
    let out = api.exported(&case, "").await;
    let of = by_caption(&out);
    assert_eq!(out.len(), 3);
    assert_eq!(out.iter().find(|e| e["schema"] == "Company").unwrap()["id"], json!(typed));
    let own = out.iter().find(|e| e["schema"] == "Ownership").unwrap();
    assert_eq!(own["properties"]["asset"], json!([typed]));
    assert_eq!(own["properties"]["owner"], json!([of["Ada Example"]["id"]]));
    let edges: Vec<(String, String)> =
        sqlx::query_as("SELECT source_id, target_id FROM graph.edge").fetch_all(&mut *conn).await.unwrap();
    assert_eq!(edges, vec![(of["Ada Example"]["id"].as_str().unwrap().to_owned(), typed)]);
    // Both ways are on the audit log, the import against its file.
    let logged: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT action, subject_id FROM core.audit_log WHERE action LIKE 'graph.%' ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(
        logged,
        vec![("graph.import".to_owned(), Some(sha256.to_owned())), ("graph.export".to_owned(), None)]
    );
    drop(conn);
    // Again: nothing new.
    let (status, again) = api.try_import(&case, sha256, None).await;
    assert_eq!((status, counts(&again), &again["statements"]), (200, [0, 0, 3, 0, 0], &json!(0)));
    api.drop().await;
}

#[tokio::test]
async fn graph008_circles_and_fragments_come_in_whole() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let text = stream(&[
        json!({"id": "a", "schema": "LegalEntity", "properties": {"name": ["A"], "parent": ["b"]}}),
        json!({"id": "b", "schema": "Company", "properties": {"name": ["B"], "parent": [{"id": "c", "schema": "Company"}]}}),
        json!({"id": "c", "schema": "Company", "properties": {"name": ["C"], "parent": ["a"]}}),
        json!({"id": "a", "schema": "Company", "properties": {"jurisdiction": "gb", "capital": 1200}}),
    ]);
    let report = api.import(&case, &text, None).await;
    assert_eq!((counts(&report), messages(&report)), ([3, 0, 0, 0, 0], vec![]));
    let out = api.exported(&case, "").await;
    let of = by_caption(&out);
    for (child, parent) in [("A", "B"), ("B", "C"), ("C", "A")] {
        assert_eq!(of[child]["properties"]["parent"], json!([of[parent]["id"]]), "{child}");
    }
    assert_eq!(of["A"]["schema"], "Company");
    assert_eq!(of["A"]["properties"]["capital"], json!(["1200"]));
    api.drop().await;
}

#[tokio::test]
async fn graph008_what_cant_be_stated_is_reported_and_the_rest_imported() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let mut text = stream(&[
        json!({"id": "p", "schema": "Person", "properties": {"name": ["Ada"], "birthDate": ["soon"], "shoeSize": ["39"], "ownershipOwner": ["o"]}}),
        json!({"id": "x", "schema": "Spaceship", "properties": {"name": ["X"]}}),
        json!({"id": "t", "schema": "Thing", "properties": {"name": ["T"]}}),
        json!({"id": "o", "schema": "Ownership", "properties": {"owner": ["p"], "asset": ["x", "gone", "o"]}}),
        json!({"id": "e", "schema": "Person", "properties": {}}),
        json!({"id": "v", "schema": "Vessel", "properties": {"name": ["Boat"], "imoNumber": ["IMO9074728"]}}),
        json!({"id": "p", "schema": "Company", "properties": {"name": ["Not Ada"]}}),
        json!({"schema": "Person", "properties": {"name": ["Nobody"]}}),
        json!({"id": "n", "schema": "Person", "properties": {"name": ["N\u{0}N"], "idNumber": [12345678901234567890123.0_f64]}}),
    ]);
    text.push_str("\n[1]\nnot json\n");
    let report = api.import(&case, &text, None).await;
    assert_eq!(
        messages(&report),
        [
            "1 Person.birthDate: not a valid date: 'soon'",
            "1 Person.ownershipOwner is a reverse property; emit it from the other side",
            "1 Person has no property 'shoeSize'",
            "2 no such schema: Spaceship",
            "3 Thing is abstract; emit one of its concrete schemata",
            "4 asset: 'x' is neither in the file nor in this case",
            "4 asset: 'gone' is neither in the file nor in this case",
            "4 asset: 'o' is the entity itself",
            "5 no property values to state",
            "6 IMO check digit fails: 'IMO9074728'; kept, but not used to identify the entity",
            "7 a Company here and a Person on line 1",
            "8 the entity has no id",
            "9 idNumber: a number too large to read exactly (1.2345678901234568e+22); write it as text",
            "11 not a JSON object",
            "12 not JSON (column 2)",
        ]
    );
    // Lines 2, 3, 7, 8, 11 and 12, and the entity with nothing to say.
    assert_eq!(counts(&report), [4, 0, 0, 7, 15]);
    let out = api.exported(&case, "").await;
    let captions: BTreeSet<&str> = by_caption(&out).into_keys().collect();
    assert_eq!(captions, BTreeSet::from(["Ada", "Boat", "NN", "Ownership"]));
    // The number is kept as stated; it just doesn't identify the vessel.
    assert_eq!(by_caption(&out)["Boat"]["properties"]["imoNumber"], json!(["IMO9074728"]));
    api.drop().await;
}

#[tokio::test]
async fn graph008_ids_belong_to_their_file_unless_it_names_a_source() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let person =
        |name: &str| stream(&[json!({"id": "1", "schema": "Person", "properties": {"name": [name]}})]);
    assert_eq!(counts(&api.import(&case, &person("Ada"), None).await), [1, 0, 0, 0, 0]);
    // Another file's "1" is another person.
    assert_eq!(counts(&api.import(&case, &person("Bob"), None).await), [1, 0, 0, 0, 0]);
    // One source: the later edition adds to the same person, and a second part can refer to it.
    assert_eq!(counts(&api.import(&case, &person("Carol"), Some("list")).await), [1, 0, 0, 0, 0]);
    let edition = stream(&[
        json!({"id": "1", "schema": "Person", "properties": {"name": ["Carol"], "nationality": ["de"]}}),
        json!({"id": "2", "schema": "Person", "properties": {"name": ["Dan"]}}),
    ]);
    assert_eq!(counts(&api.import(&case, &edition, Some("list")).await), [1, 1, 0, 0, 0]);
    let names: Vec<String> =
        api.exported(&case, "").await.iter().map(|e| e["properties"]["name"].to_string()).collect();
    assert_eq!(
        BTreeSet::from_iter(names),
        ["Ada", "Bob", "Carol", "Dan"].map(|n| format!("[\"{n}\"]")).into()
    );
    // An export edited elsewhere comes back to the entities it came from, and only to this case.
    let mut out = api.exported(&case, "").await;
    let bob = out.iter_mut().find(|e| e["caption"] == "Bob").unwrap();
    bob["properties"]["birthDate"] = json!(["1980"]);
    let bob = bob["id"].clone();
    assert_eq!(counts(&api.import(&case, &stream(&out), None).await), [0, 4, 0, 0, 0]);
    let out = api.exported(&case, "").await;
    assert_eq!(out.len(), 4);
    let of = by_caption(&out);
    assert_eq!((&of["Bob"]["id"], &of["Bob"]["properties"]["birthDate"]), (&bob, &json!(["1980"])));
    // A clash with what the case holds is reported.
    let clash = stream(&[
        json!({"id": bob, "schema": "Company", "properties": {"name": ["Bob Ltd"]}}),
        of["Ada"].clone(),
    ]);
    let report = api.import(&case, &clash, None).await;
    assert_eq!(counts(&report)[3..], [1, 1]);
    assert!(messages(&report)[0].ends_with("is a Person in this case, not a Company"), "{report}");
    api.drop().await;
}

#[tokio::test]
async fn graph008_resolution_runs_on_what_came_in() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let mine = api
        .write(&case, "Person", &[("name", "Ada"), ("email", "ada@example.org")], Source::operator())
        .await;
    let text = stream(&[
        json!({"id": "a", "schema": "Person", "properties": {"name": ["Ada E."], "email": ["ada@example.org"]}}),
        json!({"id": "m", "schema": "Membership", "properties": {"member": ["a"], "organization": ["o"]}}),
        json!({"id": "o", "schema": "Organization", "properties": {"name": ["Club"]}}),
    ]);
    assert_eq!(counts(&api.import(&case, &text, None).await), [3, 0, 0, 0, 0]);
    let out = api.exported(&case, "").await;
    assert_eq!(out.len(), 3);
    let ada = out.iter().find(|e| e["id"] == json!(mine)).unwrap();
    assert_eq!(ada["properties"]["name"], json!(["Ada", "Ada E."]));
    // The merged entity's id stays known, and the membership names the one that is left.
    assert_eq!(ada["referents"].as_array().unwrap().len(), 1);
    let membership = out.iter().find(|e| e["schema"] == "Membership").unwrap();
    assert_eq!(membership["properties"]["member"], json!([mine]));
    api.drop().await;
}

#[tokio::test]
async fn graph008_export_holds_live_statements_only() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let ada = api.write(&case, "Person", &[("name", "Ada"), ("nationality", "de")], Source::operator()).await;
    let proposal = Source {
        origin: heimdall_graph::Origin::Ai,
        ai_status: Some("proposed".to_owned()),
        ..Source::operator()
    };
    api.write(&case, "Person", &[("name", "Maybe")], proposal).await;
    let (_, body) = api.send("GET", &format!("/api/entities/{ada}"), None).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    let st = body["statements"].as_array().unwrap().iter().find(|s| s["prop"] == "nationality").unwrap();
    api.send("PATCH", &format!("/api/entities/{ada}"), Some(json!({"retract": [st["id"]]}))).await;
    api.write(&api.case().await, "Person", &[("name", "Elsewhere")], Source::operator()).await;
    let text = api.export(&case, "").await;
    let out = lines(&text);
    assert_eq!(out.len(), 1);
    assert_eq!((&out[0]["id"], &out[0]["properties"]), (&json!(ada), &json!({"name": ["Ada"]})));
    // The id comes first, so `sort` orders the file, and times are to the second in UTC.
    assert!(text.starts_with(&format!("{{\"id\":\"{ada}\",")), "{text}");
    assert_eq!(out[0]["first_seen"].as_str().unwrap().len(), "2026-01-02T03:04:05".len());
    assert_eq!(api.export(&api.case().await, "").await, "");
    api.drop().await;
}

#[tokio::test]
async fn core011_an_export_of_some_entities_holds_no_id_of_the_others() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let op = Source::operator;
    let ada = api.write(&case, "Person", &[("name", "Ada")], op()).await;
    let bob = api.write(&case, "Person", &[("name", "Bob")], op()).await;
    let firm = api.write(&case, "Company", &[("name", "Quay")], op()).await;
    let owns = api.write(&case, "Ownership", &[("owner", &ada), ("asset", &firm)], op()).await;
    let mail = api.write(&case, "Email", &[("title", "Hello"), ("emitters", &bob)], op()).await;
    let only: BTreeSet<String> = [&ada, &firm, &owns, &mail].map(Clone::clone).into();
    let mut conn = api.db.runtime().acquire().await.unwrap();
    let export = export_selected(&mut conn, &case, Vocabulary::Heimdall, &only).await.unwrap();
    let text = String::from_utf8(export.jsonl).unwrap();
    let ids: BTreeSet<String> = lines(&text).iter().map(|e| e["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, only);
    assert!(!text.contains(&bob), "{text}");
    assert_eq!(
        lines(&text).iter().find(|e| e["id"] == json!(owns)).unwrap()["properties"]["owner"],
        json!([ada])
    );
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph008_the_standard_vocabulary_leaves_out_what_ftm_has_no_schema_for() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let op = Source::operator;
    let video = api.write(&case, "Video", &[("fileName", "clip.mp4")], op()).await;
    let frame = api
        .write(
            &case,
            "HdMediaFrame",
            &[("sourceMedia", &video), ("offsetMs", "1500"), ("fileName", "f.jpg")],
            op(),
        )
        .await;
    let domain = api.write(&case, "HdDomain", &[("name", "example.org")], op()).await;
    let owner = api.write(&case, "Person", &[("name", "Ada")], op()).await;
    api.write(
        &case,
        "UnknownLink",
        &[("subject", &owner), ("object", &domain), ("role", "registrant")],
        op(),
    )
    .await;
    assert_eq!(api.exported(&case, "").await.len(), 5);
    let uri = format!("/api/cases/{case}/graph/export?vocabulary=ftm");
    let req = Request::builder().uri(&uri).body(Body::empty()).unwrap();
    let res = api.app.clone().oneshot(req).await.unwrap();
    let header = |name: &str| res.headers()[name].to_str().unwrap().to_owned();
    // The domain, and the link that would lose an end.
    assert_eq!(
        (header("x-heimdall-entities"), header("x-heimdall-left-out")),
        ("3".to_owned(), "2".to_owned())
    );
    assert_eq!(header("content-type"), "application/json+ftm");
    assert_eq!(header("content-disposition"), format!("attachment; filename=\"{case}.ftm.jsonl\""));
    let out = api.exported(&case, "?vocabulary=ftm").await;
    let ids: BTreeSet<&str> = out.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, BTreeSet::from([video.as_str(), &frame, &owner]));
    let image = out.iter().find(|e| e["id"] == json!(frame)).unwrap();
    assert_eq!((&image["schema"], &image["properties"]), (&json!("Image"), &json!({"fileName": ["f.jpg"]})));
    api.drop().await;
}

#[tokio::test]
async fn graph008_a_file_that_cant_be_imported_changes_nothing() {
    let Some(api) = Api::new().await else { return };
    let (case, other) = (api.case().await, api.case().await);
    let person = stream(&[json!({"id": "1", "schema": "Person", "properties": {"name": ["Ada"]}})]);
    let sha256 = api.evidence(&case, &person).await;
    let detail = |r: &(u16, Value)| (r.0, r.1["detail"].as_str().unwrap().to_owned());
    assert_eq!(detail(&api.try_import("nope", &sha256, None).await), (404, "case not found".to_owned()));
    // Evidence of another case isn't evidence here.
    assert_eq!(detail(&api.try_import(&other, &sha256, None).await), (404, "evidence not found".to_owned()));
    for (sha256, source) in [("ABC", None), (sha256.as_str(), Some(" ")), (&sha256, Some("a\u{0}b"))] {
        assert_eq!(api.try_import(&case, sha256, source).await.0, 422, "{sha256} {source:?}");
    }
    let csv = api.evidence(&case, "id,name\n1,Ada\n").await;
    assert_eq!(
        detail(&api.try_import(&case, &csv, None).await),
        (422, "no FollowTheMoney entities in this file (line 1: not JSON (column 1))".to_owned())
    );
    std::fs::write(api.dir.join(&sha256), person.replace("Ada", "Eve")).unwrap();
    assert_eq!(
        detail(&api.try_import(&case, &sha256, None).await),
        (409, "the evidence file no longer matches its hash".to_owned())
    );
    std::fs::remove_file(api.dir.join(&sha256)).unwrap();
    assert_eq!(api.try_import(&case, &sha256, None).await.0, 409);
    let many: String = (0..=heimdall_graph::imports::MAX_ENTITIES)
        .map(|i| format!("{{\"id\":{i},\"schema\":\"Person\"}}\n"))
        .collect();
    let many = api.evidence(&case, &many).await;
    assert_eq!(api.try_import(&case, &many, None).await.0, 413);
    assert_eq!(api.send("GET", &format!("/api/cases/{case}/graph/export?vocabulary=x"), None).await.0, 422);
    assert_eq!(api.send("GET", "/api/cases/nope/graph/export", None).await.0, 404);
    let mut conn = api.db.owner().acquire().await.unwrap();
    let written: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM graph.entity) + (SELECT count(*) FROM core.audit_log)",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(written, 0);
    drop(conn);
    api.drop().await;
}
