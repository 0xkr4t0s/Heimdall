//! MV-018 on a real database: which rows of a case become claims, about which media item, and what
//! the route answers. Skipped without the test Postgres (docs/08 §8).
#![allow(clippy::unwrap_used)]

mod common;

use common::{Seed, conforms, get};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const VIDEO: &str = "video";
const KEYFRAME: &str = "keyframe";
const PHOTO: &str = "photo";
const THUMB: &str = "thumb";
const SCREENSHOT: &str = "screenshot";
const GONE: &str = "gone";

fn hit(frame: &str, page: &str, match_type: &str, first_seen: Option<&str>) -> Value {
    json!({
        "engine": "tineye", "frame_sha256": frame, "rank": 1, "page_url": page, "canonical_url": page,
        "page_title": "Harbour fire", "match_type": match_type, "first_seen": first_seen,
        "extra": {"evidence_sha256": "page"},
    })
}

fn item<'a>(answer: &'a Value, sha: &str) -> &'a Value {
    answer["items"].as_array().unwrap().iter().find(|i| i["sha256"] == sha).unwrap()
}

fn claims<'a>(item: &'a Value, kind: &str) -> Vec<&'a Value> {
    item["claims"].as_array().unwrap().iter().filter(|c| c["kind"] == kind).collect()
}

#[tokio::test]
async fn mv018_every_time_claim_of_the_case_is_on_its_media_item() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut seed = Seed { pool: db.pool().clone(), results: 0 };
    seed.case("c1").await;

    // A downloaded video, its keyframe and platform thumbnail, an uploaded photo, a page screenshot
    // and a photo that was deleted.
    seed.run("ingest", "media_ingest", None, json!({})).await;
    seed.run("thumbs", "media_thumbs", None, json!({})).await;
    seed.item(VIDEO, "video/mp4", "2026-10-05T08:00:00Z", "download", Some("ingest"), None).await;
    seed.item("infojson", "application/json", "2026-10-05T08:00:00Z", "download", Some("ingest"), None).await;
    seed.item(KEYFRAME, "image/jpeg", "2026-10-05T08:01:00Z", "derived", None, Some(VIDEO)).await;
    seed.item(THUMB, "image/jpeg", "2026-10-05T08:01:00Z", "download", Some("thumbs"), None).await;
    seed.item(PHOTO, "image/jpeg", "2026-09-01T12:00:00Z", "upload", None, None).await;
    seed.item("exif", "application/json", "2026-09-01T12:01:00Z", "derived", None, None).await;
    seed.item(SCREENSHOT, "image/png", "2026-10-06T00:00:00Z", "capture", None, None).await;
    seed.item(GONE, "image/jpeg", "2026-08-01T12:00:00Z", "upload", None, None).await;
    seed.item("page", "text/html", "2026-10-05T09:00:00Z", "capture", None, None).await;

    // The same page downloaded twice: one upload claim, from the newer result.
    let post = |views: i64| {
        json!({"platform": "Twitter", "timestamp": "2026-10-03T10:00:00Z", "webpage_url": "https://x.com/a/1",
               "media_sha256": VIDEO, "metadata_sha256": "infojson", "views": views})
    };
    seed.result("ingest", "MediaItem", post(1)).await;
    let newest_post = seed.result("ingest", "MediaItem", post(2)).await;

    // Metadata of the photo (its dump was deleted since) and of the keyframe, which doesn't count.
    seed.run("meta", "media_metadata", None, json!({})).await;
    let tag = "ExifIFD:DateTimeOriginal";
    for sha in [PHOTO, KEYFRAME] {
        let stamp = json!({"tag": tag, "role": "created", "raw": "x", "iso": "2026-08-30T15:00:00+00:00", "zone": "explicit"});
        let payload = json!({"media_sha256": sha, "timestamps": [stamp], "created": {"tag": tag},
                             "evidence": {"exiftool": "exif", "ffprobe": null}});
        seed.result("meta", "MediaMetadata", payload).await;
    }
    seed.delete("exif").await;
    seed.delete(GONE).await;

    // Reverse search of the keyframe: a page found twice, one that only looks alike, one undated.
    seed.run("search", "revimg_tineye", None, json!({})).await;
    let page = "https://example.org/fire";
    seed.result("search", "RevImgHit", hit(KEYFRAME, page, "exact", Some("2026-10-02T00:00:00Z"))).await;
    let earlier =
        seed.result("search", "RevImgHit", hit(KEYFRAME, page, "exact", Some("2026-10-01T20:00:00Z"))).await;
    let alike = hit(KEYFRAME, "https://example.org/alike", "visually_similar", Some("2020-01-01T00:00:00Z"));
    seed.result("search", "RevImgHit", alike).await;
    seed.result("search", "RevImgHit", hit(KEYFRAME, "https://example.org/undated", "exact", None)).await;
    seed.result("search", "RevImgHit", json!({"engine": "broken"})).await;

    // The geolocation of the keyframe: a confirmed place, a sun check there and one far away, the same
    // check outside any investigation, clues, and a street view.
    seed.investigation("inv", KEYFRAME, "frame").await;
    seed.investigation("inv-shot", SCREENSHOT, "image").await;
    sqlx::query(
        "INSERT INTO geoint.candidate (id, investigation_id, geom, status, origin)
         VALUES ('cand', 'inv', ST_SetSRID(ST_MakePoint(4.40, 51.90), 4326), 'confirmed', 'operator')",
    )
    .execute(&seed.pool)
    .await
    .unwrap();
    let ask = |lat: f64| {
        json!({"mode": "times", "latitude": lat, "longitude": 4.41,
               "time_from": "2026-09-30T00:00:00Z", "time_to": "2026-10-03T00:00:00Z"})
    };
    let sun = json!({"mode": "times", "windows_total": 1,
                     "windows": [{"time_from": "2026-10-01T09:00:00Z", "time_to": "2026-10-01T09:20:00Z"}]});
    for (run, investigation, lat) in
        [("sun", Some("inv"), 51.91), ("sun-far", Some("inv"), 40.0), ("sun-loose", None, 51.91)]
    {
        seed.run(run, "geo_suncalc", investigation, ask(lat)).await;
        seed.result(run, "SunResult", sun.clone()).await;
    }
    let range =
        json!([{"kind": "time_range", "value": {"earliest": "2026-09-20T00:00:00Z", "latest": null}}]);
    seed.clue("banner", "inv", "accepted", range.clone()).await;
    seed.clue("refused", "inv", "rejected", range.clone()).await;
    // An investigation of a post says nothing of when a picture was taken (GEO-026).
    seed.investigation("inv-post", "page", "image").await;
    seed.clue("said", "inv-post", "accepted", range).await;
    seed.run("sun-post", "geo_suncalc", Some("inv-post"), ask(51.91)).await;
    seed.result("sun-post", "SunResult", sun.clone()).await;
    sqlx::query(
        "UPDATE geoint.investigation SET subject_kind = 'text', goal = 'Where?' WHERE id = 'inv-post'",
    )
    .execute(&seed.pool)
    .await
    .unwrap();
    seed.run("street", "geo_streetview", Some("inv"), json!({})).await;
    let view = json!({"pano_id": "p", "capture_date": "2024-06", "source": "google", "contributed": false});
    seed.result("street", "StreetView", view.clone()).await;
    seed.result("street", "StreetView", view).await;

    let (status, answer) = get(db.clone(), "/api/cases/c1/timeline").await;
    assert_eq!(status, 200, "{answer}");

    // Originals and what was investigated, by best estimate; the keyframe, thumbnail and deleted
    // photo are not items of their own.
    let order: Vec<&str> =
        answer["items"].as_array().unwrap().iter().map(|i| i["sha256"].as_str().unwrap()).collect();
    assert_eq!(order, [PHOTO, VIDEO, SCREENSHOT]);

    let video = item(&answer, VIDEO);
    assert_eq!(video["media_kind"], "video");
    assert_eq!(video["name"], "video.bin");
    let upload = claims(video, "upload");
    assert_eq!(upload.len(), 1);
    assert_eq!(upload[0]["id"], format!("upload:{newest_post}"));
    assert_eq!(upload[0]["evidence_sha256"], "infojson");
    assert_eq!(upload[0]["job_id"], "j-ingest");
    assert_eq!(upload[0]["trust"], "medium");
    let seen = claims(video, "first_seen");
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert_eq!(seen[0]["id"], format!("first_seen:{earlier}"));
    assert_eq!(seen[0]["evidence_sha256"], "page");
    assert_eq!(claims(video, "file_metadata").len(), 0);
    let checks = claims(video, "sun_window");
    let trust: Vec<_> =
        checks.iter().map(|c| (c["job_id"].as_str().unwrap(), c["trust"].as_str().unwrap())).collect();
    assert_eq!(trust, [("j-sun", "medium"), ("j-sun-far", "low")]);
    let clue = claims(video, "scene_clue");
    assert_eq!(clue.len(), 1);
    assert_eq!((&clue[0]["clue_id"], &clue[0]["investigation_id"]), (&json!("banner"), &json!("inv")));
    assert_eq!(claims(video, "imagery").len(), 1);
    assert_eq!(claims(video, "capture").len(), 1);

    // The clue starts the range, the crawl date ends it, and the sun check leaves only its window in
    // the days it searched: 20 to 29 September, or 1 October around 09:00 to 09:20.
    let best = &video["best"];
    assert_eq!(best["earliest"], "2026-09-20T00:00:00Z");
    assert_eq!(best["latest"], "2026-10-01T09:21:00Z");
    assert_eq!(best["windows"].as_array().unwrap().len(), 2, "{best}");
    // Both sun checks agree, and the one of low trust adds nothing the other didn't say.
    assert_eq!(video["firm"]["latest"], best["latest"]);

    // A claim outlives its evidence and says so.
    let photo = item(&answer, PHOTO);
    let exif = claims(photo, "file_metadata");
    assert_eq!(exif.len(), 1);
    assert_eq!((&exif[0]["evidence_sha256"], &exif[0]["evidence_deleted"]), (&Value::Null, &json!(true)));
    assert_eq!(photo["best"]["latest"], "2026-08-30T15:05:00Z");
    assert_eq!(photo["firm"]["latest"], "2026-09-01T12:00:00Z");

    // Investigated without any claim but its own capture.
    assert_eq!(item(&answer, SCREENSHOT)["claims"].as_array().unwrap().len(), 1);

    conforms("TimelineOut", &answer);
}

#[tokio::test]
async fn inv010_posts_with_the_same_picture_date_the_media() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    let mut seed = Seed { pool: db.pool().clone(), results: 0 };
    seed.case("c1").await;
    seed.run("ingest", "media_ingest", None, json!({})).await;
    seed.run("search", "revimg_google_lens", None, json!({})).await;
    seed.item(PHOTO, "image/jpeg", "2026-11-01T12:00:00Z", "upload", None, None).await;
    seed.item("other", "image/jpeg", "2026-11-01T12:00:00Z", "download", Some("ingest"), None).await;
    seed.item("page", "text/html", "2026-11-01T12:00:00Z", "capture", None, None).await;
    seed.delete("page").await;

    // A post on X, whose number gives its time; one that was downloaded, whose platform does; and one
    // that only looks alike.
    let post = "https://x.com/SpaceX/status/1732824684683784516";
    let tiktok = "https://www.tiktok.com/@hara_yoimiya/video/7253412088251534594";
    seed.result("search", "RevImgHit", hit(PHOTO, post, "exact", None)).await;
    seed.result("search", "RevImgHit", hit(PHOTO, tiktok, "exact", None)).await;
    let alike = "https://x.com/a/status/665052190608723968";
    seed.result("search", "RevImgHit", hit(PHOTO, alike, "visually_similar", None)).await;
    let download = json!({"platform": "TikTok", "timestamp": "2023-07-08T11:43:32Z", "webpage_url": tiktok,
                          "media_sha256": "other", "metadata_sha256": null, "uploader": "hara_yoimiya"});
    seed.result("ingest", "MediaItem", download).await;

    let (status, answer) = get(db, "/api/cases/c1/timeline").await;
    assert_eq!(status, 200, "{answer}");
    let photo = item(&answer, PHOTO);
    let posts = claims(photo, "upload");
    let told: Vec<_> = posts.iter().map(|c| (&c["source"], &c["stated"], &c["job_id"])).collect();
    assert_eq!(
        told,
        [
            (&json!("TikTok, posted by hara_yoimiya"), &json!("2023-07-08T11:43:32Z"), &json!("j-ingest")),
            (&json!("Twitter, posted by SpaceX"), &json!("2023-12-07T18:09:33.811000Z"), &json!("j-search")),
        ]
    );
    assert!(posts.iter().all(|c| c["trust"] == "medium" && c["relation"] == "before"));
    assert_eq!(posts[1]["evidence_deleted"], true);
    assert_eq!(photo["firm"]["latest"], "2023-07-08T11:43:32Z");
    // The download has its own claim, from its own result.
    assert_eq!(claims(item(&answer, "other"), "upload").len(), 1);
    conforms("TimelineOut", &answer);
}

#[tokio::test]
async fn mv018_an_empty_case_has_an_empty_timeline_and_an_unknown_one_is_404() {
    let Some(test_db) = TestDatabase::migrated().await else { return };
    let db = test_db.runtime();
    Seed { pool: db.pool().clone(), results: 0 }.case("c1").await;
    let (status, answer) = get(db.clone(), "/api/cases/c1/timeline").await;
    assert_eq!((status, &answer["items"], &answer["case_id"]), (200, &json!([]), &json!("c1")));
    let (status, problem) = get(db, "/api/cases/nope/timeline").await;
    assert_eq!((status, &problem["detail"]), (404, &json!("case not found")));
}
