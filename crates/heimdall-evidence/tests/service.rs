#![allow(clippy::unwrap_used)]
//! The Python service tests (`backend/tests/integration/test_evidence.py`, `test_neardup.py`) redone,
//! plus what the port adds.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_core::evidence::EvidenceRef;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::blobstore::{BlobError, link_or_copy_into_temp};
use heimdall_evidence::neardup::{self, NearDupError};
use heimdall_evidence::service::{self, EvidenceError, Provenance};
use heimdall_store::testing::TestDatabase;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

/// 1x1 transparent PNG (the Python tests' `PNG`).
const PNG: &str = "89504e470d0a1a0a0000000d4948445200000001000000010806000000\
                   1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082";

fn png() -> Vec<u8> {
    hex::decode(PNG).unwrap()
}

fn upload() -> Provenance {
    let mut p = Provenance::new("upload", "operator");
    p.original_name = Some("photo.txt".into());
    p
}

/// Images Python drew for the scenario fixture: the original, a recompressed crop of it (close), a
/// bigger crop (far), an unrelated picture, and four ever larger crops of a third.
type Pictures = (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<Vec<u8>>);

fn pictures() -> Pictures {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenario.json");
    let f: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let ops = f["ops"].as_array().unwrap();
    let data = |i: usize| STANDARD.decode(ops[i]["data"].as_str().unwrap()).unwrap();
    let copies = ops
        .iter()
        .rev()
        .filter(|o| o["op"] == "capture_bytes")
        .take(4)
        .map(|o| STANDARD.decode(o["data"].as_str().unwrap()).unwrap())
        .collect::<Vec<_>>();
    (data(2), data(5), data(6), data(8), copies)
}

async fn make_case(conn: &mut PgConnection, title: &str) -> String {
    let id = heimdall_core::ids::new_id();
    sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
        .bind(&id)
        .bind(title)
        .execute(conn)
        .await
        .unwrap();
    id
}

async fn setup() -> Option<(TestDatabase, tempfile::TempDir, FilesystemBlobStore)> {
    let db = TestDatabase::migrated().await?;
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    Some((db, dir, store))
}

fn blob_files(store: &FilesystemBlobStore) -> Vec<PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries {
            let p = e.unwrap().path();
            if p.is_dir() { walk(&p, out) } else { out.push(p) }
        }
    }
    let mut out = Vec::new();
    walk(&store.root().join("sha256"), &mut out);
    out
}

#[tokio::test]
async fn evd001_same_bytes_one_blob_one_row_per_case() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let (a, b) = (make_case(&mut tx, "A").await, make_case(&mut tx, "B").await);
    let ref_a = service::capture_bytes(&mut tx, &store, &a, png(), &upload()).await.unwrap();
    let again = service::capture_bytes(&mut tx, &store, &a, png(), &upload()).await.unwrap();
    let ref_b = service::capture_bytes(&mut tx, &store, &b, png(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    let digest = hex::encode(Sha256::digest(png()));
    assert!(ref_a.sha256.as_str() == digest && again.sha256 == ref_a.sha256 && ref_b.sha256 == ref_a.sha256);
    assert_eq!(blob_files(&store), vec![store.path(&digest).unwrap()]);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence.item WHERE sha256 = $1")
        .bind(&digest)
        .fetch_one(pool.pool())
        .await
        .unwrap();
    assert_eq!(rows, 2);
    db.drop().await;
}

/// Two captures of the same bytes in one case, the second begun while the first is uncommitted. The
/// first then commits or rolls back; the second's result is returned with the case.
async fn overlapping_captures(
    db: &TestDatabase,
    store: &FilesystemBlobStore,
    commit_first: bool,
) -> (String, Result<EvidenceRef, EvidenceError>) {
    let pool = db.runtime();
    let mut conn = pool.acquire().await.unwrap();
    let case_id = make_case(&mut conn, "A").await;
    let mut first = pool.begin().await.unwrap();
    service::capture_bytes(&mut first, store, &case_id, png(), &upload()).await.unwrap();

    let mut second = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *second).await.unwrap();
    let task = tokio::spawn({
        let (store, case_id) = (store.clone(), case_id.clone());
        async move {
            let captured = service::capture_bytes(&mut second, &store, &case_id, png(), &upload()).await;
            if captured.is_ok() {
                second.commit().await.unwrap();
            }
            captured
        }
    });
    // The second has seen no row and now waits for the first's transaction to end.
    let waits = async {
        while !sqlx::query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
            .bind(pid)
            .fetch_one(&mut *conn)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waits).await.expect("the second capture never waited");
    if commit_first {
        first.commit().await.unwrap()
    } else {
        first.rollback().await.unwrap()
    }
    (case_id, task.await.unwrap())
}

async fn rows_and_captures(db: &TestDatabase, case_id: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM evidence.item WHERE case_id = $1), \
         (SELECT count(*) FROM core.audit_log WHERE case_id = $1 AND action = 'evidence.capture')",
    )
    .bind(case_id)
    .fetch_one(db.runtime().pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn evd001_captures_of_the_same_bytes_at_once_share_one_row() {
    let Some((db, _dir, store)) = setup().await else { return };
    let (case_id, second) = overlapping_captures(&db, &store, true).await;
    let second = second.unwrap();
    assert_eq!(second.sha256.as_str(), hex::encode(Sha256::digest(png())));
    assert_eq!((second.case_id.as_str(), second.mime.as_str()), (case_id.as_str(), "image/png"));
    // As when one capture follows the other: one row, one audit entry.
    assert_eq!(rows_and_captures(&db, &case_id).await, (1, 1));
    db.drop().await;
}

#[tokio::test]
async fn evd001_a_capture_is_kept_when_the_one_it_waited_for_rolls_back() {
    let Some((db, _dir, store)) = setup().await else { return };
    let (case_id, second) = overlapping_captures(&db, &store, false).await;
    second.unwrap();
    assert_eq!(rows_and_captures(&db, &case_id).await, (1, 1));
    db.drop().await;
}

#[tokio::test]
async fn evd002_records_context_and_sniffs_mime() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    let r = service::capture_bytes(&mut tx, &store, &case_id, png(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let item = service::get_item(&mut conn, r.sha256.as_str(), &case_id).await.unwrap().unwrap();
    assert_eq!(item.mime, "image/png", "from the bytes, not the .txt name");
    assert_eq!((item.size, item.origin.as_str()), (png().len() as i64, "upload"));
    let (action, audit_case): (String, Option<String>) =
        sqlx::query_as("SELECT action, case_id FROM core.audit_log WHERE subject_id = $1")
            .bind(r.sha256.as_str())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!((action.as_str(), audit_case.as_deref()), ("evidence.capture", Some(case_id.as_str())));
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn evd001_hash_mismatch_before_rename_stores_nothing() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    tx.commit().await.unwrap();
    let tmp = store.temp_path().unwrap();
    std::fs::write(&tmp, png()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let err = service::capture_file(&mut tx, &store, &case_id, &tmp, &upload(), Some(&"0".repeat(64)))
        .await
        .unwrap_err();
    assert!(err.is_integrity(), "{err}");
    drop(tx);
    assert!(blob_files(&store).is_empty());
    assert!(!tmp.exists(), "the scratch file is removed");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM evidence.item").fetch_one(pool.pool()).await.unwrap();
    assert_eq!(rows, 0);
    db.drop().await;
}

#[tokio::test]
async fn evd005_missing_or_changed_blob_fails_integrity() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    let good =
        service::capture_bytes(&mut tx, &store, &case_id, b"good bytes".to_vec(), &upload()).await.unwrap();
    let gone =
        service::capture_bytes(&mut tx, &store, &case_id, b"will vanish".to_vec(), &upload()).await.unwrap();
    let changed =
        service::capture_bytes(&mut tx, &store, &case_id, b"will change".to_vec(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    std::fs::remove_file(store.path(gone.sha256.as_str()).unwrap()).unwrap();
    let p = store.path(changed.sha256.as_str()).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&p, b"tampered").unwrap();
    let mut tx = pool.begin().await.unwrap();
    let outcomes = service::verify_all(&mut tx, &store).await.unwrap();
    tx.commit().await.unwrap();
    let by = |sha: &str| outcomes.iter().find(|o| o.sha256 == sha).unwrap().clone();
    assert!(by(good.sha256.as_str()).ok);
    assert_eq!(by(gone.sha256.as_str()).detail.as_deref(), Some("blob file is missing"));
    assert_eq!(by(changed.sha256.as_str()).detail.as_deref(), Some("content hash does not match"));
    let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM evidence.integrity_check WHERE NOT ok")
        .fetch_one(pool.pool())
        .await
        .unwrap();
    assert_eq!(failed, 2);
    db.drop().await;
}

#[tokio::test]
async fn evd007_tombstone_keeps_hash_and_shared_blob() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let (a, b) = (make_case(&mut tx, "A").await, make_case(&mut tx, "B").await);
    let r = service::capture_bytes(&mut tx, &store, &a, png(), &upload()).await.unwrap();
    service::capture_bytes(&mut tx, &store, &b, png(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    let sha = r.sha256.as_str();
    let mut tx = pool.begin().await.unwrap();
    assert!(!service::tombstone_delete(&mut tx, &store, sha, &a, "duplicate upload").await.unwrap());
    tx.commit().await.unwrap();
    assert!(store.exists(sha), "case B still uses it");
    let mut tx = pool.begin().await.unwrap();
    assert!(service::tombstone_delete(&mut tx, &store, sha, &b, "not relevant").await.unwrap());
    tx.commit().await.unwrap();
    assert!(!store.exists(sha));
    let mut conn = pool.acquire().await.unwrap();
    let item = service::get_item(&mut conn, sha, &a).await.unwrap().unwrap();
    assert!(item.deleted_at.is_some() && item.tombstone_reason.as_deref() == Some("duplicate upload"));
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        service::tombstone_delete(&mut tx, &store, sha, &a, "again").await,
        Err(EvidenceError::NotFound(_))
    ));
    drop(tx);
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn evd007_the_runtime_role_cannot_rewrite_the_audit_of_a_delete() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let a = make_case(&mut tx, "A").await;
    let r = service::capture_bytes(&mut tx, &store, &a, png(), &upload()).await.unwrap();
    service::tombstone_delete(&mut tx, &store, r.sha256.as_str(), &a, "wrong file").await.unwrap();
    tx.commit().await.unwrap();
    let details: Value =
        sqlx::query_scalar("SELECT details FROM core.audit_log WHERE action = 'evidence.delete'")
            .fetch_one(pool.pool())
            .await
            .unwrap();
    assert_eq!(details, json!({"reason": "wrong file", "blob_removed": true}));
    assert!(sqlx::query("DELETE FROM core.audit_log").execute(pool.pool()).await.is_err());
    db.drop().await;
}

#[test]
fn blob_paths_reject_non_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let err = store.path("../../etc/passwd").unwrap_err();
    assert!(matches!(err, BlobError::NotADigest) && err.to_string().contains("SHA-256"));
    assert!(store.path(&"A".repeat(64)).is_err());
}

#[test]
fn evd001_stored_blobs_are_read_only_and_a_second_write_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let first = store.put_bytes(b"same").unwrap();
    let second = store.put_stream(&mut &b"same"[..]).unwrap();
    assert!(first.created && !second.created && first.sha256 == second.sha256 && first.size == 4);
    let p = store.path(&first.sha256).unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o444);
    assert_eq!(store.verify(&first.sha256).unwrap().as_deref(), Some(first.sha256.as_str()));
    // A file already on the store's filesystem is linked, not copied, and left in place.
    let source = dir.path().join("video.bin");
    std::fs::write(&source, b"big video").unwrap();
    let tmp = link_or_copy_into_temp(&store, &source).unwrap();
    let stored = store.put_file(&tmp, None).unwrap();
    assert!(source.exists() && stored.created && !tmp.exists());
    store.delete(&stored.sha256).unwrap();
    assert!(!store.exists(&stored.sha256));
}

#[test]
fn evd001_writes_of_the_same_bytes_at_once_leave_one_blob() {
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || store.put_bytes(&vec![7u8; 1 << 20]).unwrap())
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(results.iter().any(|r| r.created));
    assert_eq!(blob_files(&store).len(), 1);
    assert_eq!(std::fs::read_dir(store.root().join("tmp")).unwrap().count(), 0);
}

#[tokio::test]
async fn images_get_a_phash_at_capture_stored_as_bit64() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let (original, near, ..) = pictures();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    let a = service::capture_bytes(&mut tx, &store, &case_id, original.clone(), &upload()).await.unwrap();
    let scratch = store.temp_path().unwrap();
    std::fs::write(&scratch, &near).unwrap();
    let b = service::capture_file(&mut tx, &store, &case_id, &scratch, &upload(), None).await.unwrap();
    let text =
        service::capture_bytes(&mut tx, &store, &case_id, b"plain text".to_vec(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(a.phash, heimdall_imaging::phash::phash_or_none(&original));
    assert_eq!(b.phash, heimdall_imaging::phash::phash_or_none(&near));
    assert_eq!(text.phash, None);
    let in_db: i64 = sqlx::query_scalar("SELECT bit_count(x.phash # y.phash) FROM evidence.item x, evidence.item y WHERE x.sha256 = $1 AND y.sha256 = $2")
        .bind(a.sha256.as_str())
        .bind(b.sha256.as_str())
        .fetch_one(pool.pool())
        .await
        .unwrap();
    let expected =
        heimdall_imaging::phash::distance(a.phash.as_deref().unwrap(), b.phash.as_deref().unwrap()).unwrap();
    assert_eq!(in_db, i64::from(expected));
    db.drop().await;
}

#[tokio::test]
async fn undecodable_images_are_stored_without_a_phash() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    let r = service::capture_bytes(&mut tx, &store, &case_id, png()[..40].to_vec(), &upload()).await.unwrap();
    tx.commit().await.unwrap();
    assert!(r.mime.starts_with("image/") && r.phash.is_none());
    db.drop().await;
}

#[tokio::test]
async fn evd004_archive_urls_are_metadata_beside_an_unchanged_blob() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let manifest = b"{\"format\": \"heimdall.page_capture/1\"}\n".to_vec();
    let mut capture = Provenance::new("capture", "adapter:capture_page");
    capture.original_name = Some("capture.json".into());
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    let r = service::capture_bytes(&mut tx, &store, &case_id, manifest, &capture).await.unwrap();
    tx.commit().await.unwrap();
    let sha = r.sha256.as_str();
    let ia: Map<String, Value> =
        json!({"url": "https://web.archive.org/web/20261010171900/https://example.org/", "archived_at": "x"})
            .as_object()
            .unwrap()
            .clone();
    let today: Map<String, Value> =
        json!({"url": "https://archive.ph/AbCd1", "archived_at": null}).as_object().unwrap().clone();
    for (service_name, entry) in [("internet_archive", &ia), ("archive_today", &today)] {
        let mut tx = pool.begin().await.unwrap();
        service::record_archive(&mut tx, sha, &case_id, service_name, entry, "adapter:capture_page", None)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let mut conn = pool.acquire().await.unwrap();
    let item = service::get_item(&mut conn, sha, &case_id).await.unwrap().unwrap();
    assert_eq!(item.archive_urls, json!({"internet_archive": ia, "archive_today": today}));
    assert_eq!(store.verify(sha).unwrap().as_deref(), Some(sha), "the blob is untouched");
    let mut services: Vec<String> = sqlx::query_scalar(
        "SELECT details->>'service' FROM core.audit_log WHERE action = 'evidence.archive'",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    services.sort();
    assert_eq!(services, ["archive_today", "internet_archive"]);
    let mut tx = pool.begin().await.unwrap();
    let missing = service::record_archive(
        &mut tx,
        &"0".repeat(64),
        &case_id,
        "x",
        &Map::new(),
        "adapter:capture_page",
        None,
    )
    .await;
    assert!(matches!(missing, Err(EvidenceError::NotFound(_))));
    drop(tx);
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn mv014_flags_near_duplicates_across_cases() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let (original, recompressed, too_far, unrelated, _) = pictures();
    let ph = |d: &[u8]| heimdall_imaging::phash::phash(d).unwrap();
    let dist = |a: &[u8], b: &[u8]| i64::from(heimdall_imaging::phash::distance(&ph(a), &ph(b)).unwrap());
    assert!(
        0 < dist(&original, &recompressed)
            && dist(&original, &recompressed) <= 6
            && 6 < dist(&original, &too_far)
    );
    let mut tx = pool.begin().await.unwrap();
    let (here, other) = (make_case(&mut tx, "Here").await, make_case(&mut tx, "Elsewhere").await);
    let p = Provenance::new("upload", "operator");
    let a = service::capture_bytes(&mut tx, &store, &here, original.clone(), &p).await.unwrap();
    let lone = service::capture_bytes(&mut tx, &store, &here, unrelated, &p).await.unwrap();
    service::capture_bytes(&mut tx, &store, &here, b"not an image".to_vec(), &p).await.unwrap();
    let same = service::capture_bytes(&mut tx, &store, &other, original.clone(), &p).await.unwrap();
    let near = service::capture_bytes(&mut tx, &store, &other, recompressed.clone(), &p).await.unwrap();
    let far = service::capture_bytes(&mut tx, &store, &other, too_far, &p).await.unwrap();
    tx.commit().await.unwrap();

    let mut conn = pool.acquire().await.unwrap();
    let found = neardup::find_for_case(&mut conn, &here, 6, 20).await.unwrap();
    assert_eq!(found.iter().map(|g| g.sha256.as_str()).collect::<Vec<_>>(), [a.sha256.as_str()]);
    let group = &found[0];
    assert_eq!(group.total, 2);
    let mut got: Vec<(String, String, i64)> =
        group.matches.iter().map(|m| (m.sha256.clone(), m.case_id.clone(), m.distance)).collect();
    got.sort();
    let mut want = vec![
        (same.sha256.to_string(), other.clone(), 0),
        (near.sha256.to_string(), other.clone(), dist(&original, &recompressed)),
    ];
    want.sort();
    assert_eq!(got, want);
    let exact = neardup::find_for_case(&mut conn, &here, 0, 20).await.unwrap();
    assert_eq!(exact.iter().map(|g| g.matches.len()).collect::<Vec<_>>(), [1]);
    let loose = neardup::find_for_case(&mut conn, &here, 16, 20).await.unwrap();
    assert!(loose.iter().flat_map(|g| &g.matches).any(|m| m.sha256 == far.sha256.as_str()));
    let from_other = neardup::find_for_case(&mut conn, &other, 6, 20).await.unwrap();
    assert!(from_other.iter().all(|g| g.sha256 != far.sha256.as_str() && g.sha256 != lone.sha256.as_str()));
    assert_eq!(from_other.len(), 2, "the same bytes and the close crop flag each other and the original");
    drop(conn);
    db.drop().await;
}

#[tokio::test]
async fn mv014_keeps_the_closest_matches() {
    let Some((db, _dir, store)) = setup().await else { return };
    let pool = db.runtime();
    let (.., copies) = pictures();
    let mut tx = pool.begin().await.unwrap();
    let case_id = make_case(&mut tx, "A").await;
    for data in &copies {
        service::capture_bytes(
            &mut tx,
            &store,
            &case_id,
            data.clone(),
            &Provenance::new("upload", "operator"),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let found = neardup::find_for_case(&mut conn, &case_id, 16, 2).await.unwrap();
    assert_eq!(found.len(), 4);
    for g in &found {
        assert!(g.total == 3 && g.matches.len() == 2);
        assert!(g.matches[0].distance <= g.matches[1].distance);
    }
    assert!(matches!(
        neardup::find_for_case(&mut conn, &case_id, 17, 20).await,
        Err(NearDupError::DistanceOutOfRange)
    ));
    drop(conn);
    db.drop().await;
}
