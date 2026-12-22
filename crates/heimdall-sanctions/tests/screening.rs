//! INV-006 on a real database: loading and refreshing the collections, and screening a case against
//! them. The OpenSanctions server is a loopback stand-in behind the route's proxy.
#![allow(clippy::unwrap_used)]

mod common;

use common::{case, conforms, get, line, settings, state, state_as, world};
use heimdall_adapter_sdk::testing::Reply;
use heimdall_graph::resolution::merge;
use heimdall_graph::service::Source as Stated;
use heimdall_sanctions::load::Loaded;
use heimdall_sanctions::source::Source;
use heimdall_sanctions::{Outcome, Refreshed, SanctionsError, Which, datasets};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn loaded(refreshed: &[Refreshed]) -> &Loaded {
    match &refreshed[0].outcome {
        Ok(Outcome::Loaded(loaded)) => loaded,
        other => panic!("{other:?}"),
    }
}

fn error(refreshed: &[Refreshed]) -> String {
    refreshed[0].outcome.as_ref().unwrap_err().to_string()
}

async fn count(db: &Database, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

/// Two people, a company and a ship; the ship and the relative nobody listed are left out.
fn sanctions() -> Vec<Value> {
    let mut relative = line("Q9", "Person", json!({"name": "Relative Petrovsky"}));
    relative["target"] = json!(false);
    vec![
        line(
            "Q1",
            "Person",
            json!({"name": ["Ivan Petrovsky", "Иван Петровский"], "birthDate": "1970-03-04", "country": "ru",
                   "gender": "male", "topics": ["sanction", "role.pep"], "position": "Minister of Ports"}),
        ),
        line(
            "s1",
            "Sanction",
            json!({"entity": "Q1", "authority": "Harbour Office", "program": "PORTS", "startDate": "2022-03-01",
                   "sourceUrl": "https://list.example.org/1", "reason": "Closed the port"}),
        ),
        line("Q2", "Person", json!({"name": "Mohammed Fulani", "topics": "sanction"})),
        line(
            "C1",
            "Company",
            json!({"name": "Romashka Shipping LLC", "registrationNumber": "1027700000000", "country": "ru",
                   "topics": "sanction"}),
        ),
        line(
            "s2",
            "Sanction",
            json!({"entity": "C1", "authority": "Harbour Office", "startDate": "2023-01-01"}),
        ),
        line("s3", "Sanction", json!({"entity": "V1", "authority": "Harbour Office"})),
        line("V1", "Vessel", json!({"name": "Ivan Petrovsky", "topics": "sanction"})),
        relative,
    ]
}

#[tokio::test]
async fn inv006_a_refresh_loads_a_collection_and_then_writes_only_what_changed() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let w = world(&["sanctions"]).await;
    w.publisher.publish("sanctions", "v1", &sanctions());

    // Nothing is fetched until the operator loads it once.
    assert_eq!(w.refresh(&db, Which::Due).await.unwrap().len(), 0);
    assert_eq!(w.server.requests().len(), 0);

    let first = w.refresh(&db, Which::Configured).await.unwrap();
    let expected = Loaded { version: "v1".to_owned(), entities: 3, listings: 2, written: 3, removed: 0 };
    assert_eq!(loaded(&first), &expected);
    assert!(w.clean());
    let row = datasets(&mut db.acquire().await.unwrap()).await.unwrap().remove(0);
    assert_eq!((row.title.as_str(), row.version.as_str(), row.entities), ("List of sanctions", "v1", 3));

    // Loaded today: not due. Asked for by hand, the index alone says there is nothing newer.
    assert_eq!(w.refresh(&db, Which::Due).await.unwrap().len(), 0);
    let again = w.refresh(&db, Which::Configured).await.unwrap();
    assert_eq!(again[0].outcome.as_ref().unwrap(), &Outcome::Current { version: "v1".to_owned() });
    // Nor is the same file under another version name fetched.
    w.publisher.publish("sanctions", "v2", &sanctions());
    let again = w.refresh(&db, Which::Configured).await.unwrap();
    assert_eq!(again[0].outcome.as_ref().unwrap(), &Outcome::Current { version: "v2".to_owned() });
    assert_eq!(w.downloads(), 1);

    // One person and one designation gone, one person changed, one new.
    let mut lines = sanctions();
    lines.retain(|l| l["id"] != "Q2" && l["id"] != "s2");
    lines[0]["properties"]["position"] = json!(["Minister of Bridges"]);
    lines.push(line("Q3", "Person", json!({"name": "Jana Novotna-Test", "topics": "role.pep"})));
    w.publisher.publish("sanctions", "v3", &lines);
    // A day later the nightly job finds it.
    sqlx::query("UPDATE sanctions.dataset SET checked_at = now() - interval '1 day'")
        .execute(db.pool())
        .await
        .unwrap();
    let third = w.refresh(&db, Which::Due).await.unwrap();
    let expected = Loaded { version: "v3".to_owned(), entities: 3, listings: 1, written: 2, removed: 1 };
    assert_eq!(loaded(&third), &expected);
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM sanctions.entity ORDER BY id").fetch_all(db.pool()).await.unwrap();
    assert_eq!(ids, ["C1", "Q1", "Q3"]);
    assert_eq!(count(&db, "SELECT count(*) FROM sanctions.listing").await, 1);
    let log = count(&db, "SELECT count(*) FROM core.audit_log WHERE action = 'sanctions.load'").await;
    assert_eq!(log, 2);
    test_db.drop().await;
}

#[tokio::test]
async fn inv006_a_failed_refresh_keeps_the_old_list_and_says_why() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let w = world(&["sanctions"]).await;

    // Not published at all: nothing to store the error with, the caller has it.
    assert_eq!(
        error(&w.refresh(&db, Which::Configured).await.unwrap()),
        "OpenSanctions answered 404 Not Found"
    );
    assert_eq!(count(&db, "SELECT count(*) FROM sanctions.dataset").await, 0);

    // The connection breaks twice; the download goes on where it was.
    w.publisher.publish("sanctions", "v1", &sanctions());
    let half = w.publisher.file("sanctions")[..500].to_vec();
    w.publisher.instead([Reply::status(503), Reply::status(200).body(half)]);
    assert_eq!(loaded(&w.refresh(&db, Which::Configured).await.unwrap()).entities, 3);
    let last = w.server.requests().pop().unwrap();
    assert_eq!(last.header("range"), Some("bytes=500-"));

    let old = async || {
        let row = datasets(&mut db.acquire().await.unwrap()).await.unwrap().remove(0);
        assert_eq!((row.version.as_str(), row.entities), ("v1", 3));
        assert_eq!(count(&db, "SELECT count(*) FROM sanctions.entity").await, 3);
        row.last_error
    };
    // Another file than the index promised.
    let mut lines = sanctions();
    lines.remove(0);
    w.publisher.publish("sanctions", "v2", &lines);
    w.publisher.spoil("sanctions");
    let e = error(&w.refresh(&db, Which::Configured).await.unwrap());
    assert_eq!(e, "entities.ftm.json doesn't match its published checksum");
    assert_eq!(old().await, Some(e));
    assert!(w.clean());

    // A broken line far down: what was written before it is undone. A failed one is due at once.
    lines.push(json!("not an entity"));
    w.publisher.publish("sanctions", "v3", &lines);
    let e = error(&w.refresh(&db, Which::Due).await.unwrap());
    assert!(e.starts_with(&format!("line {} of the file can't be read", lines.len())), "{e}");
    assert_eq!(old().await, Some(e));

    // An empty list isn't taken for "nobody is sanctioned any more".
    w.publisher.publish("sanctions", "v4", &[line("V1", "Vessel", json!({"name": "Rosebud"}))]);
    let e = error(&w.refresh(&db, Which::Due).await.unwrap());
    assert_eq!(e, "sanctions lists no people or companies");
    assert_eq!(old().await, Some(e));

    // Back to normal: the error is gone.
    w.publisher.publish("sanctions", "v5", &sanctions());
    w.refresh(&db, Which::Due).await.unwrap();
    let row = datasets(&mut db.acquire().await.unwrap()).await.unwrap().remove(0);
    assert_eq!((row.version.as_str(), row.last_error), ("v5", None));
    test_db.drop().await;
}

#[tokio::test]
async fn inv006_one_refresh_at_a_time_and_none_while_the_route_is_down() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let w = world(&["sanctions"]).await;
    w.publisher.publish("sanctions", "v1", &sanctions());

    let mut other = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(1212502849)").execute(&mut *other).await.unwrap();
    let refused = w.refresh(&db, Which::Configured).await;
    assert!(matches!(refused, Err(SanctionsError::Busy)), "{refused:?}");
    other.rollback().await.unwrap();

    let down = settings(w.dir.path(), "http://127.0.0.1:9", &["sanctions"]);
    let source = Source::from_settings(&down).unwrap();
    let done = heimdall_sanctions::load::refresh_from(&db, &down, &source, Which::Configured, &|_| {}).await;
    assert!(matches!(done.unwrap()[0].outcome, Err(SanctionsError::Source(_))));
    assert_eq!(w.server.requests().len(), 0);
    test_db.drop().await;
}

#[tokio::test]
async fn inv006_an_entity_is_matched_with_scores() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    case(&db, "c1").await;
    let person =
        state(&db, "c1", "Person", json!({"name": ["Petrovski, Ivan"], "birthDate": ["1970-03-04"]})).await;
    let uri = format!("/api/entities/{person}/sanctions");

    // Nothing loaded: an answer that says so, and no matches.
    let (status, answer) = get(&db, &uri).await;
    assert_eq!((status, &answer["datasets"], &answer["matches"]), (200, &json!([]), &json!([])));
    conforms("EntitySanctionsOut", &answer);

    let w = world(&["sanctions", "peps"]).await;
    w.publisher.publish("sanctions", "v1", &sanctions());
    // The same person is in the other collection too, with another name and a post more.
    let pep = line(
        "Q1",
        "Person",
        json!({"name": "Ivan I. Petrovsky", "topics": "role.pep", "position": "Member of the Port Council"}),
    );
    w.publisher.publish("peps", "p1", &[pep]);
    w.refresh(&db, Which::Configured).await.unwrap();

    let (status, answer) = get(&db, &uri).await;
    assert_eq!(status, 200);
    conforms("EntitySanctionsOut", &answer);
    assert_eq!(
        (&answer["entity_id"], &answer["screened"], &answer["total"]),
        (&json!(person), &json!(true), &json!(1))
    );
    assert_eq!(answer["datasets"][1]["version"], "v1");
    let found = &answer["matches"][0];
    assert_eq!((&found["id"], &found["caption"]), (&json!("Q1"), &json!("Ivan Petrovsky")));
    assert!(found["score"].as_f64().unwrap() >= 0.95, "{found}");
    assert_eq!(found["name"]["name"], "Petrovski, Ivan");
    assert_eq!(found["adjustments"][0]["aspect"], "birth_date");
    assert_eq!(found["datasets"], json!(["peps", "sanctions"]));
    assert_eq!(found["topics"], json!(["role.pep", "sanction"]));
    assert_eq!(found["positions"], json!(["Minister of Ports", "Member of the Port Council"]));
    assert_eq!(found["listings"][0]["authority"], "Harbour Office");
    assert_eq!(found["listings"][0]["source_url"], "https://list.example.org/1");

    // In Cyrillic it is the same name; a year apart it is less likely the same person.
    let cyrillic =
        state(&db, "c1", "Person", json!({"name": ["Иван Петровский"], "birthDate": ["1981"]})).await;
    let (_, other) = get(&db, &format!("/api/entities/{cyrillic}/sanctions?min_score=0.5")).await;
    let lower = other["matches"][0]["score"].as_f64().unwrap();
    assert!(lower < found["score"].as_f64().unwrap() && lower >= 0.7, "{other}");
    let (_, none) = get(&db, &format!("/api/entities/{cyrillic}/sanctions?min_score=0.99")).await;
    assert_eq!((&none["matches"], &none["total"]), (&json!([]), &json!(0)));

    // A register number is enough, whatever the name.
    let company =
        state(&db, "c1", "Company", json!({"name": ["Northwind"], "registrationNumber": ["1027700000000"]}))
            .await;
    let (_, answer) = get(&db, &format!("/api/entities/{company}/sanctions")).await;
    conforms("EntitySanctionsOut", &answer);
    assert_eq!(answer["matches"][0]["identifiers"], json!(["1027700000000"]));
    assert_eq!((&answer["matches"][0]["id"], &answer["matches"][0]["name"]), (&json!("C1"), &Value::Null));
    // A person isn't matched to a company or a ship of that name.
    let domain = state(&db, "c1", "HdDomain", json!({"name": ["petrovsky.example"]})).await;
    let (status, answer) = get(&db, &format!("/api/entities/{domain}/sanctions")).await;
    assert_eq!((status, &answer["screened"]), (200, &json!(false)));
    conforms("EntitySanctionsOut", &answer);

    // Nothing of it is in the graph.
    assert_eq!(count(&db, "SELECT count(*) FROM graph.entity").await, 4);

    assert_eq!(get(&db, "/api/entities/nobody/sanctions").await.0, 404);
    assert_eq!(get(&db, &format!("{uri}?min_score=0.2")).await.0, 422);
    assert_eq!(get(&db, &format!("{uri}?min_score=high")).await.0, 422);
    test_db.drop().await;
}

#[tokio::test]
async fn inv006_a_case_lists_only_who_may_be_listed() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    case(&db, "c1").await;
    case(&db, "c2").await;
    let w = world(&["sanctions"]).await;
    w.publisher.publish("sanctions", "v1", &sanctions());

    let (_, before) = get(&db, "/api/cases/c1/sanctions").await;
    assert_eq!(
        (&before["datasets"], &before["screened"], &before["items"]),
        (&json!([]), &json!(0), &json!([]))
    );
    conforms("CaseSanctionsOut", &before);
    w.refresh(&db, Which::Configured).await.unwrap();

    state(&db, "c1", "Person", json!({"name": ["Zofia Example"]})).await;
    let similar = state(&db, "c1", "Person", json!({"name": ["Muhammad Fulani"]})).await;
    let company = state(&db, "c1", "Company", json!({"name": ["ROMASHKA SHIPPING"]})).await;
    state(&db, "c1", "HdDomain", json!({"name": ["romashka.example"]})).await;
    // Another case's, and one the AI only proposes.
    state(&db, "c2", "Person", json!({"name": ["Ivan Petrovsky"]})).await;
    let proposal = Stated::for_run("ai_extract", "ai", "r1", None, None, None);
    let proposed = state_as(
        &db,
        "c1",
        "Person",
        json!({"name": ["Ivan Petrovsky"]}),
        &Stated { run_id: None, ..proposal },
    )
    .await;

    let (status, answer) = get(&db, "/api/cases/c1/sanctions").await;
    assert_eq!(status, 200);
    conforms("CaseSanctionsOut", &answer);
    let ids = |answer: &Value| -> Vec<String> {
        let items = answer["items"].as_array().unwrap();
        items.iter().map(|i| i["entity"]["id"].as_str().unwrap().to_owned()).collect()
    };
    // The best match first; the proposal isn't among them.
    assert_eq!(ids(&answer), [company.clone(), similar.clone()]);
    assert!(!ids(&answer).contains(&proposed));
    assert_eq!((&answer["screened"], &answer["total"]), (&json!(3), &json!(3)));
    let (_, asked) = get(&db, &format!("/api/entities/{proposed}/sanctions")).await;
    assert_eq!(asked["matches"], json!([]));

    // Merged entities are one, with the names of both.
    let kept = state(&db, "c1", "Person", json!({"name": ["J. Doe-Example"]})).await;
    let mut tx = db.begin().await.unwrap();
    merge(&mut tx, &kept, &similar, "operator", "same person", None).await.unwrap();
    tx.commit().await.unwrap();
    let (_, answer) = get(&db, "/api/cases/c1/sanctions").await;
    assert_eq!(ids(&answer), [company, kept.clone()]);
    let (_, answer) = get(&db, &format!("/api/entities/{similar}/sanctions")).await;
    assert_eq!((&answer["entity_id"], &answer["matches"][0]["id"]), (&json!(kept), &json!("Q2")));

    assert_eq!(get(&db, "/api/cases/nothing/sanctions").await.0, 404);
    assert_eq!(get(&db, "/api/cases/c1/sanctions?min_score=2").await.0, 422);
    test_db.drop().await;
}

/// The two indexes still name what the loader needs. The files (over 1 GB) aren't fetched.
#[tokio::test]
#[ignore = "live: data.opensanctions.org"]
async fn inv006_live_the_published_indexes_are_read() {
    // The route of the environment, so that it also runs behind a proxy.
    let route = std::env::vars().filter(|(name, _)| name == "HEIMDALL_EGRESS__ROUTES");
    let settings = heimdall_core::config::Settings::from_vars(route).unwrap();
    let source = Source::from_settings(&settings).unwrap();
    for dataset in &settings.sanctions.datasets {
        let published = source.published(dataset).await.unwrap();
        assert!(published.size > 100_000_000, "{published:?}");
    }
}
