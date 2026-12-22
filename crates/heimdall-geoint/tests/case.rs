//! Investigations of a goal or a text in the geolocation service (AI-009, GEO-026): apart from the lists
//! of pictures, and a place they find located by the page that names it.
#![allow(clippy::unwrap_used)]

use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::{Provenance, capture_bytes};
use heimdall_geoint::GeointRoutes;
use heimdall_geoint::service::{self, Confirmation, NewCaseInvestigation, PLACE_AND_TIME, Writer};
use heimdall_geoint_types::{CandidateIn, ClueIn, ClueType};
use heimdall_store::sqlx::{self, PgConnection};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::json;

const PAGE: &str = "The pier is in Brzeg.";

async fn text(conn: &mut PgConnection, store: &FilesystemBlobStore, case_id: &str) -> String {
    let from = Provenance::new("upload", "operator");
    capture_bytes(conn, store, case_id, PAGE.into(), &from).await.unwrap().sha256.to_string()
}

fn new(goal: &str, subject: Option<&str>) -> NewCaseInvestigation {
    NewCaseInvestigation {
        goal: goal.to_owned(),
        subject_sha256: subject.map(str::to_owned),
        title: String::new(),
        mode: "autopilot".to_owned(),
    }
}

#[tokio::test]
async fn ai009_geo026_a_goal_is_kept_apart_from_the_pictures_and_located_by_its_evidence() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let budget = GeointRoutes::budget_of(&heimdall_core::config::GeointSettings::default());
    let case_id = service::new_id();
    let mut conn = db.runtime().begin().await.unwrap();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, 'Case')"#)
        .bind(&case_id)
        .execute(&mut *conn)
        .await
        .unwrap();
    let page = text(&mut conn, &store, &case_id).await;

    let long = format!("Where is the pier?\n{}", "x".repeat(300));
    let goal =
        service::create_case_investigation(&mut conn, &case_id, &new(&long, None), &budget).await.unwrap();
    assert_eq!((goal.subject_kind.as_str(), goal.title.as_str()), ("goal", "Where is the pier?"));
    assert_eq!(goal.goal.as_deref(), Some(long.as_str()));
    let view = serde_json::to_value(goal.view().unwrap()).unwrap();
    assert_eq!((&view["subject_sha256"], &view["goal"]), (&json!(""), &json!(long)));
    let post = service::create_case_investigation(&mut conn, &case_id, &new(" ", Some(&page)), &budget).await;
    assert_eq!(post.unwrap().goal.as_deref(), Some(PLACE_AND_TIME));
    let refused = service::create_case_investigation(&mut conn, &case_id, &new("", None), &budget).await;
    assert_eq!(refused.unwrap_err().to_string(), "a case investigation needs a goal or a text");
    // The geolocation screen lists pictures only, and the case's list has no pictures.
    assert_eq!(service::list_investigations(&mut conn, &case_id, None).await.unwrap().len(), 0);
    assert_eq!(service::list_case_investigations(&mut conn, &case_id).await.unwrap().len(), 2);

    // A place of a goal is confirmed at the page that names it, and only with one.
    let operator = Writer::operator();
    let mut clue = ClueIn::new(ClueType::Other);
    clue.summary = "The page names Brzeg".to_owned();
    clue.evidence_sha256 = Some(page.clone());
    let named = service::add_clues(&mut conn, &goal.id, &[clue], &operator, None).await.unwrap();
    let place = |supports: &[&str]| -> CandidateIn {
        serde_json::from_value(json!({
            "geom": {"type": "Point", "coordinates": [17.47, 50.86]}, "radius_m": 1000, "label": "Brzeg",
            "supports": supports,
        }))
        .unwrap()
    };
    let places = [place(&[]), place(&[&named[0].id])];
    let places = service::add_candidates(&mut conn, &goal.id, &places, &operator, None, None).await.unwrap();
    let how = Confirmation::default();
    let unnamed = service::confirm_candidate(&mut conn, &places[0].id, &how).await.unwrap_err();
    assert!(unnamed.to_string().contains("no evidence of the case names this place"), "{unnamed}");
    let confirmed = service::confirm_candidate(&mut conn, &places[1].id, &how).await.unwrap();
    assert!(confirmed.entity_id.is_some());
    let located: (String, String) = sqlx::query_as(
        "SELECT media.schema, hash.value FROM graph.statement subject
         JOIN graph.entity media ON media.id = subject.value
         JOIN graph.statement hash ON hash.entity_id = media.id AND hash.prop = 'contentHash'
         WHERE subject.entity_id = $1 AND subject.prop = 'subject'",
    )
    .bind(&confirmed.entity_id)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(located, ("Document".to_owned(), page));
    drop(conn);
    db.drop().await;
}
