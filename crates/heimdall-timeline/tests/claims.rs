//! MV-018, the rules of docs/03 §7 without a database: what each source is read as, which claims
//! fit together, and the estimates they leave.
#![allow(clippy::unwrap_used)]

use heimdall_geoint_types::PyDateTime;
use heimdall_timeline::claim::{
    Clue, DatedPage, SunCheck, capture, file_metadata, first_seen, imagery, scene_clues, sun_window, upload,
};
use heimdall_timeline::{Claim, Provenance, Relation, Span, Trust, Zone, resolve};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

const SAVED: OffsetDateTime = datetime!(2026-10-03 08:31 UTC);

fn saved() -> Claim {
    capture("aa", SAVED, "upload", Provenance::default())
}

fn file(platform: Option<&str>, created: &str, stamps: &[(&str, &str, &str, &str)]) -> Vec<Claim> {
    let stamps: Vec<Value> = stamps
        .iter()
        .map(|(tag, role, iso, zone)| json!({"tag": tag, "role": role, "raw": iso, "iso": iso, "zone": zone}))
        .collect();
    let payload = json!({
        "timestamps": stamps,
        "created": {"tag": created},
        "evidence": {"exiftool": "e1", "ffprobe": "e2"},
    });
    file_metadata("r1", &payload, platform, &Provenance::default())
}

/// A file whose EXIF gives one creation time.
fn exif(iso: &str, zone: &str) -> Claim {
    let tag = "ExifIFD:DateTimeOriginal";
    file(None, tag, &[(tag, "created", iso, zone)]).remove(0)
}

fn posted(iso: &str) -> Claim {
    let item = json!({"platform": "Twitter", "timestamp": iso, "metadata_sha256": "m1"});
    upload("r2", &item, Provenance::default()).unwrap()
}

fn page(id: &str, engine: &str, at: &str) -> Claim {
    let page = DatedPage {
        result_id: id.to_owned(),
        engine: engine.to_owned(),
        page_url: format!("https://example.org/{id}"),
        title: Some("Harbour fire".to_owned()),
        site: Some("Example".to_owned()),
        first_seen: PyDateTime::parse(at).unwrap(),
        evidence_sha256: Some("p1".to_owned()),
    };
    first_seen(page, Provenance::default())
}

fn sun(confirmed: bool, total: i64, windows: &[(&str, &str)]) -> Claim {
    let windows: Vec<Value> = windows.iter().map(|(a, b)| json!({"time_from": a, "time_to": b})).collect();
    let check = SunCheck {
        result_id: "s1".to_owned(),
        input: json!({"time_from": "2026-10-01T00:00:00Z", "time_to": "2026-10-03T00:00:00Z"}),
        windows: Value::Array(windows),
        total,
        place_confirmed: confirmed,
        investigation_id: "inv".to_owned(),
    };
    sun_window(&check, Provenance::default()).unwrap()
}

fn scene(accepted: bool, range: Value) -> Vec<Claim> {
    let clue = Clue {
        id: "c1".to_owned(),
        investigation_id: "inv".to_owned(),
        kind: "event_banner".to_owned(),
        summary: String::new(),
        accepted,
        constraints: json!([{"kind": "country_in", "value": ["FR"]}, {"kind": "time_range", "value": range}]),
        evidence_sha256: "f1".to_owned(),
    };
    scene_clues(&clue, &Provenance::default())
}

fn ids(claims: &[Claim]) -> Vec<(&str, bool, Vec<&str>)> {
    claims
        .iter()
        .map(|c| (c.id.as_str(), c.used, c.conflicts_with.iter().map(String::as_str).collect()))
        .collect()
}

// --- reading each source --------------------------------------------------------------------------

#[test]
fn mv018_a_file_time_without_a_zone_covers_every_zone() {
    let claim = exif("2026-10-02T14:05:06", "unknown");
    assert_eq!((claim.relation, claim.trust), (Relation::At, Trust::Low));
    assert_eq!(claim.zone, Some(Zone::Unknown));
    // 14 hours earlier (UTC+14) to 12 later (UTC-12), and five minutes for the clock.
    let span = Span::new(datetime!(2026-10-02 00:00:06 UTC), datetime!(2026-10-03 02:10:06 UTC));
    assert_eq!(claim.windows, [span]);
    assert_eq!(claim.evidence_sha256.as_deref(), Some("e1"));

    let zoned = exif("2026-10-02T14:05:06+02:00", "explicit");
    let span = Span::new(datetime!(2026-10-02 12:00:06 UTC), datetime!(2026-10-02 12:10:06 UTC));
    assert_eq!(zoned.windows, [span]);

    let day = exif("2026-10-02", "unknown");
    let span = Span::new(datetime!(2026-10-01 09:55 UTC), datetime!(2026-10-03 12:05 UTC));
    assert_eq!(day.windows, [span]);
}

#[test]
fn mv018_tags_that_agree_are_one_claim_and_only_the_best_one_dates_the_media() {
    let claims = file(
        None,
        "ExifIFD:DateTimeOriginal",
        &[
            ("IFD0:ModifyDate", "modified", "2026-10-02T18:00:00+02:00", "explicit"),
            ("ExifIFD:CreateDate", "created", "2026-10-02T14:05:06+02:00", "explicit"),
            ("ExifIFD:DateTimeOriginal", "created", "2026-10-02T14:05:06+02:00", "explicit"),
            ("Composite:SubSecCreateDate", "created", "2026-10-02T12:05:06.250000+00:00", "explicit"),
            ("Composite:GPSDateTime", "gps", "2026-10-02T12:04:58+00:00", "explicit"),
            ("XMP-photoshop:DateCreated", "created", "not a date", "unknown"),
        ],
    );
    let seen: Vec<_> = claims.iter().map(|c| (c.relation, c.source.as_str())).collect();
    assert_eq!(
        seen,
        [
            (Relation::At, "ExifIFD:CreateDate, ExifIFD:DateTimeOriginal, Composite:SubSecCreateDate"),
            (Relation::At, "Composite:GPSDateTime"),
            (Relation::Before, "IFD0:ModifyDate"),
        ]
    );
    assert_eq!(claims[2].windows, [Span::until(datetime!(2026-10-02 16:05 UTC))]);
}

#[test]
fn mv018_a_platform_copy_was_encoded_by_the_platform() {
    let stamp = [("ffprobe:format.creation_time", "created", "2026-10-02T12:00:00+00:00", "explicit")];
    let own = file(None, stamp[0].0, &stamp).remove(0);
    let theirs = file(Some("Youtube"), stamp[0].0, &stamp).remove(0);
    assert_eq!((own.relation, theirs.relation), (Relation::At, Relation::Before));
    assert_eq!(theirs.evidence_sha256.as_deref(), Some("e2"));
    assert!(theirs.reason.contains("Youtube"));
    // A camera's own tag survives in what a platform passes on untouched.
    let tag = "ExifIFD:DateTimeOriginal";
    let kept = file(Some("Flickr"), tag, &[(tag, "created", "2026-10-02T12:00:00", "unknown")]).remove(0);
    assert_eq!(kept.relation, Relation::At);
}

#[test]
fn mv018_a_clock_that_was_never_set_dates_nothing() {
    for iso in ["1904-01-01T00:00:00+00:00", "1970-01-01T01:00:00+01:00", "1980-01-01T00:03:10"] {
        let mut claims = vec![exif(iso, "explicit"), saved()];
        let found = resolve(&mut claims);
        assert_eq!(claims[0].relation, Relation::Reference, "{iso}");
        assert!(!claims[0].used && claims[0].conflicts_with.is_empty(), "{iso}");
        assert_eq!(found.best.earliest, None, "{iso}");
    }
}

#[test]
fn mv018_an_upload_date_is_the_platforms_word() {
    let claim = posted("2026-10-02T20:00:00Z");
    assert_eq!((claim.relation, claim.trust), (Relation::Before, Trust::Medium));
    assert_eq!(claim.windows, [Span::until(datetime!(2026-10-02 20:00 UTC))]);
    assert_eq!(claim.evidence_sha256.as_deref(), Some("m1"));

    // A day only: until it ended in the last time zone.
    let day = json!({"platform": "Dailymotion", "upload_date": "2026-10-02", "timestamp": null});
    let claim = upload("r", &day, Provenance::default()).unwrap();
    assert_eq!(claim.windows, [Span::until(datetime!(2026-10-03 12:00 UTC))]);
    assert_eq!(claim.zone, Some(Zone::Unknown));

    // A page yt-dlp has no platform for dates itself.
    let page = json!({"platform": "Generic", "timestamp": "2026-10-02T20:00:00Z"});
    assert_eq!(upload("r", &page, Provenance::default()).unwrap().trust, Trust::Low);
    assert_eq!(upload("r", &json!({"platform": "Twitter"}), Provenance::default()), None);
}

#[test]
fn mv018_a_page_date_is_weaker_than_a_crawl_date() {
    let dated = page("g", "google_lens", "2026-09-30T00:00:00Z");
    assert_eq!((dated.trust, dated.stated.as_deref()), (Trust::Low, Some("2026-09-30")));
    assert_eq!(dated.windows, [Span::until(datetime!(2026-10-01 12:00 UTC))]);
    let crawled = page("t", "tineye", "2026-09-30T06:30:00Z");
    assert_eq!(crawled.trust, Trust::Medium);
    assert_eq!(crawled.windows, [Span::until(datetime!(2026-09-30 06:30 UTC))]);
}

#[test]
fn mv018_imagery_is_a_reference_and_a_contributed_one_is_weaker() {
    let view = json!({"source": "google", "capture_date": "2024-02", "contributed": false,
                      "evidence_sha256": "v1", "url": "https://www.google.com/maps/@1,2"});
    let claim = imagery("r", &view, "inv", Provenance::default()).unwrap();
    assert_eq!((claim.relation, claim.trust), (Relation::Reference, Trust::Medium));
    assert_eq!(claim.windows, [Span::new(datetime!(2024-02-01 00:00 UTC), datetime!(2024-03-01 00:00 UTC))]);
    let theirs = json!({"capture_date": "2024-02", "contributed": true});
    assert_eq!(imagery("r", &theirs, "inv", Provenance::default()).unwrap().trust, Trust::Low);
    for bad in
        [json!({"capture_date": null}), json!({"capture_date": "2024"}), json!({"capture_date": "2024-13"})]
    {
        assert_eq!(imagery("r", &bad, "inv", Provenance::default()), None);
    }
}

#[test]
fn mv018_only_time_ranges_of_a_clue_are_claims() {
    let accepted = scene(true, json!({"earliest": "2026-10-01T00:00:00Z"}));
    assert_eq!(accepted.len(), 1);
    assert_eq!((accepted[0].id.as_str(), accepted[0].trust), ("scene:c1:1", Trust::Medium));
    assert_eq!(accepted[0].windows, [Span::from(datetime!(2026-10-01 00:00 UTC))]);
    assert_eq!(accepted[0].source, "event banner");
    assert_eq!(scene(false, json!({"latest": "2026-10-01T00:00:00Z"}))[0].trust, Trust::Low);
    assert_eq!(scene(true, json!({})), []);
}

// --- putting them together ------------------------------------------------------------------------

#[test]
fn mv018_the_estimate_is_what_every_claim_that_fits_leaves() {
    let mut claims =
        vec![exif("2026-10-02T14:05:06+02:00", "explicit"), posted("2026-10-02T20:00:00Z"), saved()];
    let found = resolve(&mut claims);
    assert_eq!(found.best.earliest, Some(datetime!(2026-10-02 12:00:06 UTC)));
    assert_eq!(found.best.latest, Some(datetime!(2026-10-02 12:10:06 UTC)));
    // The file's own word decides it, so the estimate is no better than that.
    assert_eq!((found.best.trust, found.best.basis), (Some(Trust::Low), vec!["file:r1:0".to_owned()]));
    // Without the file, only that it was posted by then; saving it later adds nothing.
    assert_eq!(found.firm.windows, [Span::until(datetime!(2026-10-02 20:00 UTC))]);
    assert_eq!((found.firm.trust, found.firm.basis), (Some(Trust::Medium), vec!["upload:r2".to_owned()]));
    assert!(claims.iter().all(|c| c.used && c.conflicts_with.is_empty()));
}

#[test]
fn mv018_a_file_dated_after_it_was_posted_is_contradicted_and_set_aside() {
    let mut claims = vec![exif("2026-10-02T21:00:00Z", "explicit"), posted("2026-10-02T20:00:00Z"), saved()];
    let found = resolve(&mut claims);
    assert_eq!(
        ids(&claims),
        [
            ("file:r1:0", false, vec!["upload:r2"]),
            ("upload:r2", true, vec!["file:r1:0"]),
            ("capture", true, vec![]),
        ]
    );
    assert_eq!(found.best, found.firm);
    assert_eq!(found.best.latest, Some(datetime!(2026-10-02 20:00 UTC)));
}

#[test]
fn mv018_a_clock_a_few_minutes_fast_is_no_contradiction() {
    let mut claims = vec![exif("2026-10-02T20:04:00Z", "explicit"), posted("2026-10-02T20:00:00Z")];
    let found = resolve(&mut claims);
    assert!(claims[0].used);
    let span = Span::new(datetime!(2026-10-02 19:59 UTC), datetime!(2026-10-02 20:00 UTC));
    assert_eq!(found.best.windows, [span]);
}

#[test]
fn mv018_an_older_copy_beats_the_files_own_date() {
    let mut claims = vec![
        exif("2026-10-02T12:00:00Z", "explicit"),
        page("old", "google_lens", "2019-03-04T00:00:00Z"),
        saved(),
    ];
    let found = resolve(&mut claims);
    assert_eq!(found.best.latest, Some(datetime!(2019-03-05 12:00 UTC)));
    assert_eq!(claims[0].conflicts_with, ["first_seen:old"]);
    // The page's date is no firm limit: someone has to look at the page first.
    assert_eq!(found.firm.basis, ["capture"]);
    assert_eq!(found.firm.trust, Some(Trust::High));
}

#[test]
fn mv018_a_sun_check_speaks_only_for_the_dates_it_searched() {
    let windows =
        [("2026-10-01T07:00:00Z", "2026-10-01T07:20:00Z"), ("2026-10-02T07:01:00Z", "2026-10-02T07:21:00Z")];
    // Alone it can't say the media isn't older than the search.
    let mut claims = vec![sun(true, 2, &windows), saved()];
    let found = resolve(&mut claims);
    assert_eq!(claims[0].trust, Trust::Medium);
    assert_eq!((found.best.earliest, found.best.latest), (None, Some(SAVED)));
    assert_eq!(found.best.windows.len(), 4);

    // With a day from the file it picks that day's window.
    let mut claims = vec![exif("2026-10-02T09:10:00", "unknown"), sun(false, 2, &windows), saved()];
    let found = resolve(&mut claims);
    let span = Span::new(datetime!(2026-10-02 07:00 UTC), datetime!(2026-10-02 07:22 UTC));
    assert_eq!(found.best.windows, [span]);
    assert_eq!(found.best.basis, ["file:r1:0", "sun:s1"]);

    // A file time in the dates searched, when the sun stood elsewhere, contradicts it.
    let mut claims = vec![exif("2026-10-02T15:00:00Z", "explicit"), sun(true, 2, &windows), saved()];
    resolve(&mut claims);
    assert_eq!(claims[0].conflicts_with, ["sun:s1"]);
    assert!(!claims[0].used);

    // One outside them doesn't.
    let mut claims = vec![exif("2026-09-20T15:00:00Z", "explicit"), sun(true, 2, &windows), saved()];
    resolve(&mut claims);
    assert!(claims[0].used && claims[0].conflicts_with.is_empty());
}

#[test]
fn mv018_a_sun_check_with_no_match_rules_its_dates_out_and_one_with_too_many_nothing() {
    let mut claims = vec![exif("2026-10-02T15:00:00Z", "explicit"), sun(true, 0, &[]), saved()];
    resolve(&mut claims);
    assert_eq!(claims[0].conflicts_with, ["sun:s1"]);
    assert!(claims[1].stated.as_deref().unwrap().starts_with("No match between"));

    // The adapter dropped windows that would fit as well: the ones it kept rule nothing out.
    let mut claims = vec![
        exif("2026-10-02T15:00:00Z", "explicit"),
        sun(true, 60, &[("2026-10-01T07:00:00Z", "2026-10-01T07:20:00Z")]),
    ];
    resolve(&mut claims);
    assert_eq!(claims[1].relation, Relation::Reference);
    assert!(claims[0].used && !claims[1].used);
}

#[test]
fn mv018_claims_that_fit_in_pairs_but_not_together_still_say_what_they_contradict() {
    let windows =
        [("2026-10-01T07:00:00Z", "2026-10-01T07:20:00Z"), ("2026-10-02T07:00:00Z", "2026-10-02T07:20:00Z")];
    let clue = scene(true, json!({"earliest": "2026-10-01T06:00:00Z", "latest": "2026-10-02T06:00:00Z"}));
    // A day-long file date that meets the clue's range and the sun's second window, never both.
    let mut claims =
        vec![exif("2026-10-02T16:30:00", "unknown"), sun(true, 2, &windows), clue[0].clone(), saved()];
    let found = resolve(&mut claims);
    assert!(!claims[0].used);
    assert_eq!(claims[0].conflicts_with, ["sun:s1", "scene:c1:1"]);
    let span = Span::new(datetime!(2026-10-01 06:59 UTC), datetime!(2026-10-01 07:21 UTC));
    assert_eq!(found.best.windows, [span]);
}
