//! INV-011 on a real database: the reference shelf loaded and refreshed, a case held against it, and a
//! record copied into the case and taken out again. The publisher is a loopback stand-in; every name is
//! invented.
#![allow(clippy::unwrap_used)]

mod common;

use common::{case, conforms, line, state, world};
use heimdall_graph::imports;
use heimdall_sanctions::reference::load::Loaded;
use heimdall_sanctions::reference::{Outcome, Refreshed};
use heimdall_sanctions::{SanctionsError, Which};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const SHELF: &str = "example_leaks";

fn loaded(refreshed: &[Refreshed]) -> &Loaded {
    match &refreshed[0].outcome {
        Ok(Outcome::Loaded(loaded)) => loaded,
        other => panic!("{other:?}"),
    }
}

async fn count(db: &Database, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

fn page(id: &str) -> String {
    format!("https://leaks.example.org/nodes/{id}")
}

/// Two officers and an agent, two offshore companies, what links them, an address and a line of a schema
/// nobody knows. Nothing in such a dataset is a target.
fn leaks() -> Vec<Value> {
    let mut lines = vec![
        line(
            "n1",
            "LegalEntity",
            json!({"name": "Le Minh", "country": "vn", "publisher": "Example Papers", "sourceUrl": page("n1")}),
        ),
        line("n2", "LegalEntity", json!({"name": "Zofia Example-Nowak", "sourceUrl": page("n2")})),
        line(
            "n3",
            "Company",
            json!({"name": "Bluewater Harbor Holdings Ltd.", "jurisdiction": "vg", "topics": "corp.offshore",
                   "registrationNumber": "554433", "incorporationDate": "2004-05-06", "sourceUrl": page("n3"),
                   "addressEntity": "a1"}),
        ),
        line("n4", "Company", json!({"name": "Quillfeather Ventures S.A.", "jurisdiction": "pa"})),
        line("a1", "Address", json!({"full": "1 Example Quay, Road Town"})),
        line(
            "n1-n3-shareholder-of",
            "Ownership",
            json!({"owner": "n1", "asset": "n3", "role": "shareholder of", "startDate": ["2006-01-01", "2005-02-03"]}),
        ),
        line(
            "n2-n3-director-of",
            "Directorship",
            json!({"director": "n2", "organization": "n3", "role": "director of", "endDate": "2010-01-01"}),
        ),
        line("n2-n9-director-of", "Directorship", json!({"director": "n2", "organization": "n9"})),
        line("n5", "Company", json!({"name": "Relay Agents", "parent": "n4"})),
        line("x1", "Spaceship", json!({"name": "Le Minh"})),
        line("x2", "Ownership", json!({"role": "owner of nothing"})),
    ];
    for line in &mut lines {
        line["target"] = json!(false);
    }
    lines
}

#[tokio::test]
async fn inv011_a_dataset_is_loaded_whole_and_then_only_its_differences() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let w = world(&[SHELF]).await;
    w.publisher.publish(SHELF, "v1", &leaks());

    // Nothing is fetched until the operator loads it once.
    assert_eq!(w.shelve(&db, Which::Due).await.unwrap().len(), 0);
    assert_eq!(w.server.requests().len(), 0);

    let first = w.shelve(&db, Which::Configured).await.unwrap();
    // Without the unknown schema and the link that names nobody.
    let expected = Loaded { version: "v1".to_owned(), records: 6, links: 3, written: 9, removed: 0 };
    assert_eq!(loaded(&first), &expected);
    assert!(w.clean());
    assert_eq!(count(&db, "SELECT count(*) FROM sanctions.entity").await, 0);

    // The index alone says there is nothing newer; asked again after a week, not before.
    let again = w.shelve(&db, Which::Configured).await.unwrap();
    assert_eq!(again[0].outcome.as_ref().unwrap(), &Outcome::Current { version: "v1".to_owned() });
    sqlx::query("UPDATE reference.dataset SET checked_at = now() - interval '6 days'")
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(w.shelve(&db, Which::Due).await.unwrap().len(), 0);
    assert_eq!(w.downloads(), 1);

    // An officer and a link gone, a company changed, a company new.
    let mut lines = leaks();
    lines.retain(|l| l["id"] != "n5" && l["id"] != "n2-n9-director-of");
    lines[3]["properties"]["status"] = json!(["Struck off"]);
    lines.push(line("n6", "Company", json!({"name": "Harrowgate Trustees"})));
    w.publisher.publish(SHELF, "v2", &lines);
    sqlx::query("UPDATE reference.dataset SET checked_at = now() - interval '7 days'")
        .execute(db.pool())
        .await
        .unwrap();
    let second = w.shelve(&db, Which::Due).await.unwrap();
    let expected = Loaded { version: "v2".to_owned(), records: 6, links: 2, written: 2, removed: 2 };
    assert_eq!(loaded(&second), &expected);
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM reference.record UNION ALL SELECT id FROM reference.link ORDER BY id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(ids, ["a1", "n1", "n1-n3-shareholder-of", "n2", "n2-n3-director-of", "n3", "n4", "n6"]);
    let log = "SELECT count(*) FROM core.audit_log WHERE action = 'reference.load'";
    assert_eq!(count(&db, log).await, 2);
    test_db.drop().await;
}

#[tokio::test]
async fn inv011_a_failed_refresh_keeps_the_old_edition_and_says_why() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let w = world(&[SHELF]).await;
    w.publisher.publish(SHELF, "v1", &leaks());
    w.shelve(&db, Which::Configured).await.unwrap();

    let mut lines = leaks();
    lines.remove(0);
    lines.push(json!("not an entity"));
    w.publisher.publish(SHELF, "v2", &lines);
    let failed = w.shelve(&db, Which::Configured).await.unwrap();
    let error = failed[0].outcome.as_ref().unwrap_err().to_string();
    assert!(error.starts_with(&format!("line {} of the file can't be read", lines.len())), "{error}");
    // Nor is an edition without a thing in it taken for the end of the dataset; a failed one is due.
    w.publisher.publish(SHELF, "v3", &[line("x1", "Spaceship", json!({"name": "Rosebud"}))]);
    let failed = w.shelve(&db, Which::Due).await.unwrap();
    let error = failed[0].outcome.as_ref().unwrap_err().to_string();
    assert_eq!(error, "example_leaks holds no entities this version can read");
    assert!(w.clean());

    case(&db, "c1").await;
    let person = state(&db, "c1", "Person", json!({"name": ["Zofia Example-Nowak"]})).await;
    let (_, answer) = w.ask(&db, &format!("/api/entities/{person}/reference"), None).await;
    assert_eq!((&answer["datasets"][0]["version"], &answer["total"]), (&json!("v1"), &json!(1)));
    assert_eq!(answer["datasets"][0]["last_error"], json!(error));

    let mut other = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(1212502598)").execute(&mut *other).await.unwrap();
    let refused = w.shelve(&db, Which::Configured).await;
    assert!(matches!(refused, Err(SanctionsError::Busy)), "{refused:?}");
    other.rollback().await.unwrap();
    test_db.drop().await;
}

/// `{"name": …, "url": …}`: the index is read where it is, and the messages name that publisher.
#[tokio::test]
async fn inv011_a_dataset_can_come_from_another_publisher() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut w = world(&[SHELF]).await;
    w.publisher.publish(SHELF, "v1", &leaks());
    let set = &mut w.settings.reference.datasets[0];
    set.name = "my_copy".to_owned();
    set.url = Some(format!("{}/datasets/latest/{SHELF}/index.json", common::BASE));
    assert_eq!(loaded(&w.shelve(&db, Which::Configured).await.unwrap()).records, 6);

    let set = &mut w.settings.reference.datasets[0];
    set.url = Some("http://files.example.net/none/index.json".to_owned());
    let failed = w.shelve(&db, Which::Configured).await.unwrap();
    let error = failed[0].outcome.as_ref().unwrap_err().to_string();
    assert_eq!(error, "files.example.net answered 404 Not Found");
    // A name goes into a file name.
    w.settings.reference.datasets[0].name = "../up".to_owned();
    let failed = w.shelve(&db, Which::Configured).await.unwrap();
    assert!(matches!(failed[0].outcome, Err(SanctionsError::Data(_))));
    test_db.drop().await;
}

#[tokio::test]
async fn inv011_an_entity_is_matched_and_its_record_shown_with_its_links() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    case(&db, "c1").await;
    let w = world(&[SHELF]).await;
    let company =
        state(&db, "c1", "Company", json!({"name": ["Bluewater Harbour Holdings"], "jurisdiction": ["vg"]}))
            .await;
    let uri = format!("/api/entities/{company}/reference");

    // An empty shelf: an answer that says so.
    let (status, answer) = w.ask(&db, &uri, None).await;
    assert_eq!((status, &answer["datasets"], &answer["matches"]), (200, &json!([]), &json!([])));
    conforms("EntityReferenceOut", &answer);

    w.publisher.publish(SHELF, "v1", &leaks());
    w.shelve(&db, Which::Configured).await.unwrap();
    let (status, answer) = w.ask(&db, &uri, None).await;
    assert_eq!(status, 200);
    conforms("EntityReferenceOut", &answer);
    let shelf = &answer["datasets"][0];
    assert_eq!(
        (&shelf["publisher"], &shelf["published_on"], &shelf["records"], &shelf["links"]),
        (&json!("Example Press"), &json!("2026-12-13"), &json!(6), &json!(3))
    );
    let found = &answer["matches"][0];
    assert_eq!((&answer["total"], &found["id"], &found["dataset"]), (&json!(1), &json!("n3"), &json!(SHELF)));
    assert!(found["score"].as_f64().unwrap() > 0.8, "{found}");
    assert_eq!(found["properties"]["incorporationDate"], json!(["2004-05-06"]));
    assert_eq!((&found["source_url"], &found["in_case"]), (&json!(page("n3")), &Value::Null));
    let owner = json!({"id": "n1", "schema": "LegalEntity", "caption": "Le Minh", "source_url": page("n1")});
    let director = json!({"id": "n2", "schema": "LegalEntity", "caption": "Zofia Example-Nowak", "source_url": page("n2")});
    assert_eq!(
        found["links"],
        json!([
            {"schema": "Ownership", "label": "shareholder of", "outgoing": false, "start_date": "2005-02-03",
             "end_date": null, "others": [owner]},
            {"schema": "Directorship", "label": "director of", "outgoing": false, "start_date": null,
             "end_date": "2010-01-01", "others": [director]},
        ])
    );
    assert_eq!(found["links_total"], 2);

    // A person whose first name is also a joining word of company names, against a record that may be a
    // person; a company of that name isn't one.
    let person = state(&db, "c1", "Person", json!({"name": ["Minh Le"]})).await;
    let (_, answer) = w.ask(&db, &format!("/api/entities/{person}/reference"), None).await;
    assert_eq!((&answer["matches"][0]["id"], &answer["matches"][0]["score"]), (&json!("n1"), &json!(1.0)));
    assert_eq!(answer["matches"][0]["links"][0]["outgoing"], true);
    // A link without words of its own, to a record the dataset doesn't have.
    let officer = state(&db, "c1", "Person", json!({"name": ["Zofia Example-Nowak"]})).await;
    let (_, answer) = w.ask(&db, &format!("/api/entities/{officer}/reference"), None).await;
    let bare = &answer["matches"][0]["links"][1];
    assert_eq!((&bare["label"], &bare["others"]), (&json!("Directorship"), &json!([])));

    // The case names all three, the best first; a domain isn't looked for.
    let domain = state(&db, "c1", "HdDomain", json!({"name": ["bluewater.example"]})).await;
    let (_, answer) = w.ask(&db, &format!("/api/entities/{domain}/reference"), None).await;
    assert_eq!(answer["searched"], false);
    conforms("EntityReferenceOut", &answer);
    let (status, answer) = w.ask(&db, "/api/cases/c1/reference", None).await;
    assert_eq!((status, &answer["searched"], &answer["total"]), (200, &json!(3), &json!(3)));
    conforms("CaseReferenceOut", &answer);
    let items: Vec<_> =
        answer["items"].as_array().unwrap().iter().map(|i| i["entity"]["id"].as_str().unwrap()).collect();
    assert_eq!(items, [person.as_str(), officer.as_str(), company.as_str()]);

    // The search wrote nothing.
    assert_eq!(count(&db, "SELECT count(*) FROM graph.entity").await, 4);
    assert_eq!(w.ask(&db, "/api/cases/nothing/reference", None).await.0, 404);
    assert_eq!(w.ask(&db, "/api/entities/nobody/reference", None).await.0, 404);
    assert_eq!(w.ask(&db, &format!("{uri}?min_score=0.2"), None).await.0, 422);
    test_db.drop().await;
}

#[tokio::test]
async fn inv011_a_record_enters_the_case_with_its_links_and_leaves_with_one_undo() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    case(&db, "c1").await;
    case(&db, "c2").await;
    let w = world(&[SHELF]).await;
    w.publisher.publish(SHELF, "v1", &leaks());
    w.shelve(&db, Which::Configured).await.unwrap();
    let mine = state(
        &db,
        "c1",
        "Company",
        json!({"name": ["Bluewater Harbor Holdings Ltd."], "jurisdiction": ["vg"]}),
    )
    .await;

    let add = "/api/cases/c1/reference/records";
    let body = json!({"dataset": SHELF, "record": "n3"});
    let (status, added) = w.ask(&db, add, Some(body.clone())).await;
    assert_eq!(status, 201, "{added}");
    conforms("ReferenceAddedOut", &added);
    // The company, its address, two officers and two links.
    assert_eq!(
        (&added["links"], &added["links_left_out"], &added["created"]),
        (&json!(2), &json!(0), &json!(6))
    );
    // Of one name and country with an entity of the case: the operator decides.
    assert_eq!((&added["merged"], &added["suggested"]), (&json!(0), &json!(1)));
    let entity = added["entity_id"].as_str().unwrap().to_owned();
    assert!(entity != mine);

    // Every value cites a file that says which edition of which dataset it is from.
    let sha256 = added["evidence_sha256"].as_str().unwrap();
    let (name, url, origin, from): (String, String, String, Value) = sqlx::query_as(
        "SELECT original_name, source_url, origin, transform FROM evidence.item WHERE sha256 = $1",
    )
    .bind(sha256)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(name, "example_leaks-2026-12-13-n3.ftm.jsonl");
    assert_eq!(url, format!("{}/artifacts/{SHELF}/v1/entities.ftm.json", common::BASE));
    assert_eq!(
        (origin.as_str(), &from["version"], &from["record"]),
        ("download", &json!("v1"), &json!("n3"))
    );
    let cited = "SELECT count(DISTINCT evidence_sha256) FROM graph.statement WHERE import_only";
    assert_eq!(count(&db, cited).await, 1);
    let mut conn = db.acquire().await.unwrap();
    let import = imports::list(&mut conn, "c1").await.unwrap().remove(0);
    assert_eq!((import.kind.as_str(), import.source.as_deref()), ("reference", Some(SHELF)));
    assert_eq!(import.report.problems, []);
    drop(conn);

    // The match now says where it is; adding it again adds nothing.
    let (_, answer) = w.ask(&db, &format!("/api/entities/{mine}/reference"), None).await;
    assert_eq!(answer["matches"][0]["in_case"], json!(entity));
    // The overview is about the case's own entities, not about those the shelf brought.
    let (_, overview) = w.ask(&db, "/api/cases/c1/reference", None).await;
    assert_eq!((&overview["total"], &overview["items"][0]["entity"]["id"]), (&json!(1), &json!(mine)));
    let (_, again) = w.ask(&db, add, Some(body)).await;
    assert_eq!(
        (&again["entity_id"], &again["created"], &again["statements"]),
        (&json!(entity), &json!(0), &json!(0))
    );
    // Its officer brings only what is new, and leaves out the link to nowhere.
    let (_, officer) = w.ask(&db, add, Some(json!({"dataset": SHELF, "record": "n2"}))).await;
    assert_eq!(
        (&officer["links"], &officer["links_left_out"], &officer["created"]),
        (&json!(1), &json!(1), &json!(0))
    );

    let mut tx = db.begin().await.unwrap();
    for import in imports::list(&mut tx, "c1").await.unwrap() {
        imports::undo(&mut tx, &import.id, "operator").await.unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(count(&db, "SELECT count(*) FROM graph.entity WHERE NOT emptied").await, 1);
    let (_, answer) = w.ask(&db, &format!("/api/entities/{mine}/reference"), None).await;
    assert_eq!(answer["matches"][0]["in_case"], Value::Null);

    for (uri, body, status) in [
        ("/api/cases/nothing/reference/records", json!({"dataset": SHELF, "record": "n3"}), 404),
        (add, json!({"dataset": "other", "record": "n3"}), 404),
        (add, json!({"dataset": SHELF, "record": "n9"}), 404),
        (add, json!({"dataset": SHELF}), 422),
        (add, json!({"dataset": SHELF, "record": ""}), 422),
    ] {
        let (got, answer) = w.ask(&db, uri, Some(body)).await;
        assert_eq!(got, status, "{answer}");
    }
    test_db.drop().await;
}

/// Some firms in the Offshore Leaks have tens of thousands of links.
#[tokio::test]
async fn inv011_a_record_with_very_many_links_brings_the_first_200() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    case(&db, "c1").await;
    let w = world(&[SHELF]).await;
    let mut lines = vec![line("agent", "LegalEntity", json!({"name": "Relay Agents Bureau"}))];
    for n in 0..250 {
        let company = format!("co{n:03}");
        lines.push(line(&company, "Company", json!({"name": format!("Shelfco {n}")})));
        let link = json!({"agent": "agent", "client": company, "role": "intermediary of"});
        lines.push(line(&format!("agent-{company}"), "Representation", link));
    }
    w.publisher.publish(SHELF, "v1", &lines);
    w.shelve(&db, Which::Configured).await.unwrap();
    let (_, added) = w
        .ask(&db, "/api/cases/c1/reference/records", Some(json!({"dataset": SHELF, "record": "agent"})))
        .await;
    assert_eq!(
        (&added["links"], &added["links_left_out"], &added["created"]),
        (&json!(200), &json!(50), &json!(401))
    );
    let agent = added["entity_id"].as_str().unwrap();
    let (_, answer) = w.ask(&db, &format!("/api/entities/{agent}/reference"), None).await;
    let found = &answer["matches"][0];
    assert_eq!((found["links"].as_array().unwrap().len(), &found["links_total"]), (10, &json!(250)));
    assert_eq!(found["in_case"], json!(agent));
    test_db.drop().await;
}

/// The index still names what the loader needs. The file (1.9 GB) isn't fetched.
#[tokio::test]
#[ignore = "live: data.opensanctions.org"]
async fn inv011_live_the_index_of_the_offshore_leaks_is_read() {
    let route = std::env::vars().filter(|(name, _)| name == "HEIMDALL_EGRESS__ROUTES");
    let settings = heimdall_core::config::Settings::from_vars(route).unwrap();
    let source = heimdall_sanctions::source::Source::from_settings(&settings).unwrap();
    for dataset in &settings.reference.datasets {
        let published = source.published(&dataset.name).await.unwrap();
        assert!(published.size > 100_000_000 && published.published_on.is_some(), "{published:?}");
    }
}
