//! MV-019 on a real database: which media an event has, where each was confirmed to be, what their
//! times say together, and what the routes write to the graph. Skipped without the test Postgres
//! (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Seed, conforms, get, send};
use heimdall_ftm::Props;
use heimdall_graph::resolution::merge;
use heimdall_graph::service::{Origin, Source, WriteOptions, write_entity};
use heimdall_store::Database;
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const URL: &str = "/api/cases/c1/incidents";

/// A SHA-256 that reads as one, which `contentHash` asks for.
fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

async fn seeded(test_db: &TestDatabase) -> (Database, Seed) {
    let db = test_db.runtime();
    let seed = Seed { pool: db.pool().clone(), results: 0 };
    seed.case("c1").await;
    (db, seed)
}

async fn write(db: &Database, schema: &str, props: &[(&str, &str)], onto: Option<&str>) -> String {
    write_as(db, "c1", schema, props, onto, &Source::operator()).await
}

async fn write_as(
    db: &Database,
    case_id: &str,
    schema: &str,
    pairs: &[(&str, &str)],
    onto: Option<&str>,
    source: &Source,
) -> String {
    let mut props = Props::new();
    for (name, value) in pairs {
        props.set(*name, [*value]);
    }
    let mut tx = db.begin().await.unwrap();
    let options = WriteOptions { entity_id: onto.map(str::to_owned), ..WriteOptions::default() };
    let written = write_entity(&mut tx, case_id, schema, &props, source, options).await.unwrap();
    tx.commit().await.unwrap();
    written.entity.id
}

/// What confirming a candidate writes.
async fn confirm(
    db: &Database,
    subject: &str,
    investigation: &str,
    lat: &str,
    lon: &str,
    at: &str,
) -> String {
    let props = [
        ("name", "Quay"),
        ("subject", subject),
        ("latitude", lat),
        ("longitude", lon),
        ("accuracyM", "40"),
        ("method", "manual"),
        ("investigation", investigation),
        ("confirmedAt", at),
    ];
    write(db, "HdGeolocation", &props, None).await
}

async fn count(db: &Database, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

fn shas(incident: &Value) -> Vec<&str> {
    let media = incident["media"].as_array().unwrap();
    media.iter().map(|m| m["media"]["sha256"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn mv019_an_incident_shows_its_media_with_confirmed_places_and_times() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let (db, mut seed) = seeded(&test_db).await;
    let (photo, video, keyframe, late) = (sha('a'), sha('b'), sha('c'), sha('d'));
    seed.item(&photo, "image/jpeg", "2026-09-01T12:00:00Z", "upload", None, None).await;
    seed.item(&video, "video/mp4", "2026-10-05T08:00:00Z", "upload", None, None).await;
    seed.item(&keyframe, "image/jpeg", "2026-10-05T08:01:00Z", "derived", None, Some(&video)).await;
    seed.item(&late, "image/png", "2026-10-06T00:00:00Z", "upload", None, None).await;
    // Something else of the case, which the incident must not show.
    seed.item(&sha('e'), "image/png", "2026-10-06T00:00:00Z", "upload", None, None).await;
    // The late photo's camera says 5 October, after the first photo was already saved.
    seed.run("meta", "media_metadata", None, json!({})).await;
    let tag = "ExifIFD:DateTimeOriginal";
    let stamp = json!({"tag": tag, "role": "created", "raw": "x", "iso": "2026-10-05T07:00:00+00:00", "zone": "explicit"});
    let payload =
        json!({"media_sha256": late, "timestamps": [stamp], "created": {"tag": tag}, "evidence": {}});
    seed.result("meta", "MediaMetadata", payload).await;

    // The photo is in the graph already; the others get their entity with the incident. The keyframe
    // stands for its video, also when both are named.
    let known = write(&db, "Image", &[("contentHash", &photo), ("title", "From the quay")], None).await;
    let body = json!({"name": " Harbour fire ", "summary": "Smoke over the port",
                      "media": [photo, keyframe, video, late]});
    let (status, made) = send(db.clone(), "POST", URL, Some(body)).await;
    assert_eq!(status, 201, "{made}");
    conforms("IncidentOut", &made);
    assert_eq!((&made["name"], &made["schema"]), (&json!("Harbour fire"), &json!("Event")));
    assert_eq!(made["summary"], json!(["Smoke over the port"]));
    assert_eq!(shas(&made), [photo.as_str(), &late, &video]);
    assert_eq!(made["spread_m"], Value::Null);
    let documents = "SELECT count(*) FROM graph.entity WHERE schema IN ('Image', 'Video')";
    assert_eq!(count(&db, documents).await, 3);
    // Each link cites the item it links.
    let cited = "SELECT count(*) FROM graph.statement p JOIN graph.statement h ON h.entity_id = p.value
                 WHERE p.prop = 'proof' AND h.prop = 'contentHash' AND h.value = p.evidence_sha256";
    assert_eq!(count(&db, cited).await, 3);
    let id = made["entity_id"].as_str().unwrap().to_owned();

    // The video was located through its keyframe, twice in one investigation: the second position
    // counts, whole. The photo was located twice, once by an investigation the case doesn't have.
    seed.investigation("inv", &keyframe, "frame").await;
    let frame = write(&db, "Image", &[("contentHash", &keyframe)], None).await;
    confirm(&db, &frame, "inv", "10.5", "20.5", "2026-10-07T10:00:00+00:00").await;
    confirm(&db, &frame, "inv", "51.9", "4.4", "2026-10-07T11:00:00+00:00").await;
    confirm(&db, &known, "gone", "51.9", "4.4", "2026-10-07T09:00:00+00:00").await;
    confirm(&db, &known, "gone-too", "51.91", "4.4", "2026-10-08T09:00:00+00:00").await;

    let (status, seen) = get(db.clone(), &format!("{URL}/{id}")).await;
    assert_eq!(status, 200, "{seen}");
    conforms("IncidentOut", &seen);
    let places = |n: usize| seen["media"][n]["locations"].as_array().unwrap();
    assert_eq!(places(2).len(), 1);
    let place = &places(2)[0];
    assert_eq!((&place["latitude"], &place["longitude"]), (&json!(51.9), &json!(4.4)));
    assert_eq!((&place["accuracy_m"], &place["method"]), (&json!(40.0), &json!("manual")));
    assert_eq!((&place["subject_sha256"], &place["investigation_id"]), (&json!(keyframe), &json!("inv")));
    let latitudes: Vec<_> = places(0).iter().map(|p| p["latitude"].as_f64().unwrap()).collect();
    assert_eq!(latitudes, [51.91, 51.9]);
    assert_eq!(places(0)[0]["investigation_id"], Value::Null);
    assert_eq!(places(1).len(), 0);
    // A hundredth of a degree of latitude.
    assert_eq!(seen["spread_m"], json!(1112.0));

    // The camera's date puts the late photo after the first one; without it nothing keeps them apart.
    let apart = |n: usize| seen["media"][n]["apart_from"].clone();
    assert_eq!((apart(0), apart(1), apart(2)), (json!([late]), json!([photo]), json!([])));
    let first_saved = json!([{"start": null, "end": "2026-09-01T12:00:00Z"}]);
    assert_eq!(seen["together"], json!({"best": [], "firm": first_saved}));

    let (_, list) = get(db, URL).await;
    conforms("IncidentsOut", &list);
    assert_eq!(list["total"], 1);
    assert_eq!((&list["items"][0]["media"], &list["items"][0]["located"]), (&json!(3), &json!(2)));
}

#[tokio::test]
async fn mv019_media_are_added_once_and_taken_off_again() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let (db, seed) = seeded(&test_db).await;
    let (photo, video, keyframe, gone, page) = (sha('a'), sha('b'), sha('c'), sha('d'), sha('e'));
    seed.item(&photo, "image/jpeg", "2026-09-01T12:00:00Z", "upload", None, None).await;
    seed.item(&video, "video/mp4", "2026-10-05T08:00:00Z", "upload", None, None).await;
    seed.item(&keyframe, "image/jpeg", "2026-10-05T08:01:00Z", "derived", None, Some(&video)).await;
    seed.item(&gone, "image/jpeg", "2026-09-01T12:00:00Z", "upload", None, None).await;
    seed.item(&page, "text/html", "2026-09-01T12:00:00Z", "capture", None, None).await;
    seed.delete(&gone).await;

    let (status, made) = send(db.clone(), "POST", URL, Some(json!({"name": "Fire"}))).await;
    assert_eq!((status, &made["media"], &made["together"]), (201, &json!([]), &Value::Null));
    let one = format!("{URL}/{}", made["entity_id"].as_str().unwrap());
    let media = format!("{one}/media");

    // A video linked through its keyframe's entity counts as the video, and isn't linked again.
    let frame = write(&db, "Image", &[("contentHash", &keyframe)], None).await;
    write(&db, "Event", &[("proof", &frame)], made["entity_id"].as_str()).await;
    let proofs = "SELECT count(*) FROM graph.statement WHERE prop = 'proof' AND retracted_at IS NULL";
    for _ in 0..2 {
        let body = json!({"media": [video, photo]});
        let (status, seen) = send(db.clone(), "POST", &media, Some(body)).await;
        assert_eq!((status, shas(&seen)), (200, vec![photo.as_str(), &video]));
        assert_eq!(count(&db, proofs).await, 2);
    }

    // Nothing is added when one of them can't be.
    for bad in [&gone, &page, &sha('f')] {
        let body = json!({"media": [photo, bad]});
        let (status, problem) = send(db.clone(), "POST", &media, Some(body.clone())).await;
        assert_eq!(status, 422);
        assert_eq!(problem["detail"], format!("no such image or video in this case: {bad}"));
        let body = json!({"name": "Another", "media": body["media"]});
        assert_eq!(send(db.clone(), "POST", URL, Some(body)).await.0, 422);
    }
    assert_eq!(get(db.clone(), URL).await.1["total"], 1);

    let (status, seen) = send(db.clone(), "DELETE", &format!("{media}/{video}"), None).await;
    assert_eq!((status, shas(&seen)), (200, vec![photo.as_str()]));
    let (status, problem) = send(db.clone(), "DELETE", &format!("{media}/{video}"), None).await;
    assert_eq!((status, &problem["detail"]), (404, &json!("the incident has no such image or video")));
    // The link is retracted, not erased, and the video is still in the case.
    assert_eq!(count(&db, "SELECT count(*) FROM graph.statement WHERE prop = 'proof'").await, 2);
    let timeline = get(db.clone(), "/api/cases/c1/timeline").await.1;
    assert_eq!(timeline["items"].as_array().unwrap().len(), 2);

    // A photo deleted later is no media any more, but the event still cites it.
    seed.delete(&photo).await;
    let (_, seen) = get(db, &one).await;
    assert_eq!((shas(&seen), seen["other_documents"].as_array().unwrap().len()), (vec![], 1));
}

#[tokio::test]
async fn mv019_events_from_elsewhere_are_incidents_and_proposals_are_not() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let (db, seed) = seeded(&test_db).await;
    let photo = sha('a');
    // A page screenshot, which is no media item of the timeline by itself.
    seed.item(&photo, "image/png", "2026-09-01T12:00:00Z", "capture", None, None).await;
    let shot = write(&db, "Image", &[("contentHash", &photo)], None).await;
    let report = write(&db, "Document", &[("title", "Police report")], None).await;
    let feed = [("name", "Explosion"), ("source", "acled"), ("sourceEventId", "7"), ("startDate", "2026-09")];
    let conflict = write(&db, "HdConflictEvent", &feed, None).await;
    let event = write(&db, "Event", &[("name", "Fire"), ("location", "Pier 4")], None).await;
    write(&db, "Event", &[("proof", &report)], Some(&event)).await;
    write(&db, "Event", &[("proof", &shot)], Some(&event)).await;
    let person = write(&db, "Person", &[("name", "A Witness")], None).await;

    // An AI run's event, and its word that the photo shows the conflict event.
    let ai = Source {
        origin: Origin::Ai,
        actor: "adapter:ai_extract".to_owned(),
        ai_status: Some("proposed".to_owned()),
        ..Source::operator()
    };
    write_as(&db, "c1", "Event", &[("name", "A guess")], None, &ai).await;
    write_as(&db, "c1", "HdConflictEvent", &[("proof", &shot)], Some(&conflict), &ai).await;

    let (_, list) = get(db.clone(), URL).await;
    let rows: Vec<_> =
        list["items"].as_array().unwrap().iter().map(|i| (&i["entity_id"], &i["media"])).collect();
    // With media first, though the other one changed later.
    assert_eq!(rows, [(&json!(event), &json!(1)), (&json!(conflict), &json!(0))]);

    let (_, seen) = get(db.clone(), &format!("{URL}/{event}")).await;
    assert_eq!(shas(&seen), [photo.as_str()]);
    assert_eq!(seen["location"], json!(["Pier 4"]));
    let other = json!([{"entity_id": report, "schema": "Document", "caption": "Police report"}]);
    assert_eq!(seen["other_documents"], other);
    let (_, seen) = get(db.clone(), &format!("{URL}/{conflict}")).await;
    assert_eq!((&seen["start_date"], &seen["media"]), (&json!(["2026-09"]), &json!([])));

    // Merged with another event, it shows as that one under both ids.
    let kept = write(&db, "Event", &[("name", "Port fire")], None).await;
    let mut tx = db.begin().await.unwrap();
    merge(&mut tx, &kept, &event, "operator", "test", None).await.unwrap();
    tx.commit().await.unwrap();
    for id in [&kept, &event] {
        let (status, seen) = get(db.clone(), &format!("{URL}/{id}")).await;
        assert_eq!((status, &seen["entity_id"], shas(&seen)), (200, &json!(kept), vec![photo.as_str()]));
    }
    let (status, seen) = send(db.clone(), "DELETE", &format!("{URL}/{event}/media/{photo}"), None).await;
    assert_eq!((status, shas(&seen)), (200, vec![]));

    // Another case's event, something that is no event, and nothing at all.
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ('c2', 'Other')"#)
        .execute(db.pool())
        .await
        .unwrap();
    let foreign = write_as(&db, "c2", "Event", &[("name", "Elsewhere")], None, &Source::operator()).await;
    for id in [&foreign, &person, &"nope".to_owned()] {
        for (method, uri, body) in [
            ("GET", format!("{URL}/{id}"), None),
            ("POST", format!("{URL}/{id}/media"), Some(json!({"media": [photo]}))),
            ("DELETE", format!("{URL}/{id}/media/{photo}"), None),
        ] {
            let (status, problem) = send(db.clone(), method, &uri, body).await;
            assert_eq!((status, &problem["detail"]), (404, &json!("incident not found")), "{method} {uri}");
        }
    }
}

#[tokio::test]
async fn mv019_what_the_routes_refuse() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let (db, _) = seeded(&test_db).await;
    let many: Vec<String> = (0..201).map(|n| format!("{n:064}")).collect();
    for (body, at) in [
        (json!({}), "name"),
        (json!({"name": "  "}), "name"),
        (json!({"name": "x".repeat(301)}), "name"),
        (json!({"name": "Fire", "summary": "x".repeat(5001)}), "summary"),
        (json!({"name": "Fire", "media": many}), "media"),
        (json!({"name": "Fire", "media": "all"}), "media"),
    ] {
        let (status, problem) = send(db.clone(), "POST", URL, Some(body)).await;
        assert_eq!((status, &problem["errors"][0]["loc"]), (422, &json!(["body", at])), "{problem}");
    }
    for (method, body) in [("GET", None), ("POST", Some(json!({"name": "Fire"})))] {
        let (status, problem) = send(db.clone(), method, "/api/cases/nope/incidents", body).await;
        assert_eq!((status, &problem["detail"]), (404, &json!("case not found")));
    }
    assert_eq!(get(db, URL).await.1, json!({"case_id": "c1", "items": [], "total": 0}));
}
