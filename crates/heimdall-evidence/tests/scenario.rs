#![allow(clippy::unwrap_used)]
//! The evidence service run through the steps the Python service ran in `scenario.json`
//! (`scripts/rust_parity/evidence_fixtures.py`): every answer, and the rows, audit entries, blobs and
//! file modes left behind, must be the ones Python left (timestamps aside).

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::neardup::{self, NearDupError};
use heimdall_evidence::service::{self, EvidenceError, Provenance};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenario.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn data(op: &Value) -> Vec<u8> {
    STANDARD.decode(op["data"].as_str().unwrap()).unwrap()
}

fn s(op: &Value, key: &str) -> String {
    op[key].as_str().unwrap().to_owned()
}

fn provenance(p: &Value) -> Provenance {
    let opt = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
    Provenance {
        origin: s(p, "origin"),
        actor: s(p, "actor"),
        source_url: opt("source_url"),
        original_name: opt("original_name"),
        adapter: opt("adapter"),
        adapter_version: opt("adapter_version"),
        run_id: opt("run_id"),
        derived_from_sha256: opt("derived_from_sha256"),
        transform: p.get("transform").and_then(Value::as_object).cloned(),
    }
}

fn reference(r: &heimdall_core::evidence::EvidenceRef) -> Value {
    serde_json::to_value(r).unwrap()
}

fn files_under(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test]
async fn evd_the_service_does_what_the_python_service_did() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let f = fixture();
    let dir = tempfile::tempdir().unwrap();
    let store = FilesystemBlobStore::new(dir.path()).unwrap();
    let pool = db.runtime();
    let ops = f["ops"].as_array().unwrap();
    let expected = f["results"].as_array().unwrap();
    assert_eq!(ops.len(), expected.len());

    for (i, (op, want)) in ops.iter().zip(expected).enumerate() {
        let mut tx = pool.begin().await.unwrap();
        let got: Value = match op["op"].as_str().unwrap() {
            "case" => {
                sqlx::query(r#"INSERT INTO core."case" (id, title) VALUES ($1, $2)"#)
                    .bind(s(op, "id"))
                    .bind(s(op, "title"))
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                Value::Null
            }
            "capture_bytes" => {
                let r = service::capture_bytes(
                    &mut tx,
                    &store,
                    &s(op, "case"),
                    data(op),
                    &provenance(&op["provenance"]),
                )
                .await
                .unwrap();
                reference(&r)
            }
            "capture_file" => {
                let bytes = data(op);
                let tmp = store.temp_path().unwrap();
                std::fs::write(&tmp, &bytes).unwrap();
                let expected_sha = match op["expected"].as_str() {
                    Some("right") => Some(hex::encode(Sha256::digest(&bytes))),
                    other => other.map(str::to_owned),
                };
                match service::capture_file(
                    &mut tx,
                    &store,
                    &s(op, "case"),
                    &tmp,
                    &provenance(&op["provenance"]),
                    expected_sha.as_deref(),
                )
                .await
                {
                    Ok(r) => reference(&r),
                    Err(e) if e.is_integrity() => {
                        json!({"error": "integrity", "message": e.to_string(), "temp_left": tmp.exists()})
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            "archive" => {
                let entry: Map<String, Value> = op["entry"].as_object().unwrap().clone();
                match service::record_archive(
                    &mut tx,
                    &s(op, "sha"),
                    &s(op, "case"),
                    &s(op, "service"),
                    &entry,
                    &s(op, "actor"),
                    op["run_id"].as_str(),
                )
                .await
                {
                    Ok(()) => Value::Null,
                    Err(EvidenceError::NotFound(_)) => json!({"error": "not_found"}),
                    Err(e) => panic!("{e}"),
                }
            }
            "tombstone" => match service::tombstone_delete(
                &mut tx,
                &store,
                &s(op, "sha"),
                &s(op, "case"),
                &s(op, "reason"),
            )
            .await
            {
                Ok(removed) => json!({"blob_removed": removed}),
                Err(EvidenceError::NotFound(_)) => json!({"error": "not_found"}),
                Err(e) => panic!("{e}"),
            },
            "tamper" => {
                let p = store.path(&s(op, "sha")).unwrap();
                if op["data"].is_null() {
                    std::fs::remove_file(&p).unwrap();
                } else {
                    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
                    std::fs::write(&p, data(op)).unwrap();
                }
                Value::Null
            }
            "verify_all" => {
                let outcomes = service::verify_all(&mut tx, &store).await.unwrap();
                outcomes
                    .iter()
                    .map(|o| json!({"sha256": o.sha256, "ok": o.ok, "observed_sha256": o.observed_sha256, "detail": o.detail}))
                    .collect()
            }
            "neardup" => {
                let found = neardup::find_for_case(
                    &mut tx,
                    &s(op, "case"),
                    op["max_distance"].as_i64().unwrap(),
                    op["per_item"].as_i64().unwrap(),
                )
                .await;
                match found {
                    Ok(groups) => groups
                        .iter()
                        .map(|g| {
                            json!({"sha256": g.sha256, "total": g.total, "matches": g.matches.iter().map(|m| json!({
                                "sha256": m.sha256, "case_id": m.case_id, "distance": m.distance, "mime": m.mime,
                                "original_name": m.original_name, "origin": m.origin, "derived_from_sha256": m.derived_from_sha256,
                            })).collect::<Vec<_>>()})
                        })
                        .collect(),
                    Err(e @ NearDupError::DistanceOutOfRange) => json!({"error": e.to_string()}),
                    Err(e) => panic!("{e}"),
                }
            }
            "legacy_text" => {
                let blob = store.put_bytes(&data(op)).unwrap();
                if op.get("remove_blob").and_then(Value::as_bool) == Some(true) {
                    store.delete(&blob.sha256).unwrap();
                }
                sqlx::query(
                    "INSERT INTO evidence.item (sha256, case_id, size, mime, original_name, captured_at, origin) \
                     VALUES ($1, $2, $3, $4, $5, now(), 'upload')",
                )
                .bind(&blob.sha256)
                .bind(s(op, "case"))
                .bind(i64::try_from(blob.size).unwrap())
                .bind(s(op, "mime"))
                .bind(op["original_name"].as_str())
                .execute(&mut *tx)
                .await
                .unwrap();
                Value::Null
            }
            "index_text" => {
                json!(service::index_text(&mut tx, &store, op["limit"].as_i64().unwrap()).await.unwrap())
            }
            "list" => {
                let limit = op["limit"].as_i64().unwrap();
                let mut pages = Vec::new();
                let mut before = None;
                loop {
                    let items = service::list_items(
                        &mut tx,
                        &s(op, "case"),
                        limit,
                        before.as_ref().map(|(at, sha): &(time::OffsetDateTime, String)| (*at, sha.as_str())),
                    )
                    .await
                    .unwrap();
                    pages.push(items.iter().map(|i| i.sha256.clone()).collect::<Vec<_>>());
                    if (items.len() as i64) < limit {
                        break;
                    }
                    let last = items.last().unwrap();
                    before = Some((last.captured_at, last.sha256.clone()));
                }
                json!(pages)
            }
            other => panic!("unknown step {other}"),
        };
        tx.commit().await.unwrap();
        assert_eq!(&got, want, "step {i}: {}", op["op"]);
    }

    // What the steps left behind.
    let state = &f["state"];
    let mut conn = pool.acquire().await.unwrap();
    let items = sqlx::query(
        "SELECT sha256, case_id, size, mime, original_name, source_url, origin, adapter, adapter_version, \
         run_id, derived_from_sha256, transform::text AS transform, jsonb_typeof(transform) AS transform_type, \
         archive_urls::text AS archive_urls, deleted_at IS NOT NULL AS deleted, tombstone_reason, \
         phash::text AS phash_bits, text_content, text_extracted IS NOT NULL AS has_tsvector \
         FROM evidence.item ORDER BY case_id, sha256",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let items: Vec<Value> = items
        .iter()
        .map(|r| {
            json!({
                "sha256": r.get::<String, _>("sha256"), "case_id": r.get::<String, _>("case_id"), "size": r.get::<i64, _>("size"),
                "mime": r.get::<String, _>("mime"), "original_name": r.get::<Option<String>, _>("original_name"),
                "source_url": r.get::<Option<String>, _>("source_url"), "origin": r.get::<String, _>("origin"),
                "adapter": r.get::<Option<String>, _>("adapter"), "adapter_version": r.get::<Option<String>, _>("adapter_version"),
                "run_id": r.get::<Option<String>, _>("run_id"), "derived_from_sha256": r.get::<Option<String>, _>("derived_from_sha256"),
                "transform": r.get::<Option<String>, _>("transform"), "transform_type": r.get::<Option<String>, _>("transform_type"),
                "archive_urls": r.get::<String, _>("archive_urls"), "deleted": r.get::<bool, _>("deleted"),
                "tombstone_reason": r.get::<Option<String>, _>("tombstone_reason"), "phash_bits": r.get::<Option<String>, _>("phash_bits"),
                "text_content": r.get::<Option<String>, _>("text_content"), "has_tsvector": r.get::<bool, _>("has_tsvector"),
            })
        })
        .collect();
    assert_eq!(Value::Array(items), state["items"]);

    let checks =
        sqlx::query("SELECT sha256, ok, observed_sha256, detail FROM evidence.integrity_check ORDER BY id")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    let checks: Vec<Value> = checks
        .iter()
        .map(|r| json!({"sha256": r.get::<String, _>("sha256"), "ok": r.get::<bool, _>("ok"), "observed_sha256": r.get::<Option<String>, _>("observed_sha256"), "detail": r.get::<Option<String>, _>("detail")}))
        .collect();
    assert_eq!(Value::Array(checks), state["integrity_checks"]);

    let audits = sqlx::query("SELECT actor, action, case_id, subject_type, subject_id, details::text AS details FROM core.audit_log ORDER BY id")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let audits: Vec<Value> = audits
        .iter()
        .map(|r| {
            json!({"actor": r.get::<String, _>("actor"), "action": r.get::<String, _>("action"), "case_id": r.get::<Option<String>, _>("case_id"),
                   "subject_type": r.get::<Option<String>, _>("subject_type"), "subject_id": r.get::<Option<String>, _>("subject_id"),
                   "details": r.get::<Option<String>, _>("details")})
        })
        .collect();
    assert_eq!(Value::Array(audits), state["audit"]);
    let chain = heimdall_store::audit::verify_chain(&mut conn).await.unwrap();
    assert!(chain.ok);

    let blobs = files_under(&dir.path().join("sha256"));
    let mut names: Vec<String> =
        blobs.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(json!(names), state["blobs"]);
    let mut modes: Vec<String> = blobs
        .iter()
        .map(|p| format!("0o{:o}", std::fs::metadata(p).unwrap().permissions().mode() & 0o777))
        .collect();
    modes.sort();
    modes.dedup();
    assert_eq!(json!(modes), state["blob_modes"]);
    assert_eq!(files_under(&dir.path().join("tmp")).len(), 0, "scratch files left");
    drop(conn);
    db.drop().await;
}
