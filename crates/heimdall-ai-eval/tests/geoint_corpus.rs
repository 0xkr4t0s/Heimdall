//! What the geolocation corpus's reader accepts and refuses (GEO-021).
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::Path;

use heimdall_ai_eval::geoint_eval::{CorpusError, fingerprint, load};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn jpeg() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbImage::new(8, 8).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

/// The photo with an APP1 segment behind its start marker.
fn with_app1(payload: &[u8]) -> Vec<u8> {
    let photo = jpeg();
    let length = u16::try_from(payload.len() + 2).unwrap().to_be_bytes();
    [&photo[..2], &[0xFF, 0xE1], &length, payload, &photo[2..]].concat()
}

/// EXIF with one entry in its first directory: `tag`, pointing at a directory of `entries`.
fn exif(tag: u16, entries: u16) -> Vec<u8> {
    let mut tiff = b"Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
    tiff.extend(tag.to_le_bytes());
    tiff.extend([4, 0, 1, 0, 0, 0]);
    tiff.extend(26u32.to_le_bytes()); // after this entry and the next-directory offset
    tiff.extend([0; 4]);
    tiff.extend(entries.to_le_bytes());
    tiff.extend(vec![0; usize::from(entries) * 12 + 4]);
    tiff
}

fn line() -> Value {
    json!({"id": "p001", "file": "photos/p001.jpg", "lat": 50.06, "lon": 19.94, "country": "PL",
           "accuracy_m": 100, "tags": ["urban"]})
}

/// A corpus of `lines`, with `photo` as every photo they could name.
fn corpus(lines: &[Value], photo: &[u8]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["photos", "chains"] {
        std::fs::create_dir(dir.path().join(folder)).unwrap();
        std::fs::write(dir.path().join(folder).join(".gitkeep"), "").unwrap();
    }
    std::fs::write(dir.path().join("photos/p001.jpg"), photo).unwrap();
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(dir.path().join("manifest.jsonl"), text.join("\n")).unwrap();
    dir
}

fn problems(dir: &Path) -> Vec<String> {
    match load(dir) {
        Ok(_) => Vec::new(),
        Err(CorpusError(problems)) => problems,
    }
}

/// The problems of the one-photo corpus with some of its fields changed.
fn changed(fields: Value) -> Vec<String> {
    let mut line = line();
    line.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    problems(corpus(&[line], &jpeg()).path())
}

#[test]
fn geo021_a_good_corpus_loads() {
    let dir = corpus(&[line()], &jpeg());
    let items = load(dir.path()).unwrap();
    assert_eq!((items.len(), items[0].id.as_str(), items[0].reference_chain.as_ref()), (1, "p001", None));
    let smoke = Path::new(env!("CARGO_MANIFEST_DIR")).join("geoint_corpus");
    assert_eq!(load(&smoke).unwrap().len(), 2);
}

#[test]
fn geo021_a_wrong_field_is_named() {
    for (fields, want) in [
        (json!({"id": "P 1"}), "id \"P 1\" is not lower-case letters"),
        (json!({"tags": []}), "tags is empty"),
        (json!({"tags": ["Urban"]}), "tag \"Urban\" is not"),
        (json!({"lat": 91}), "91, 19.94 is not a latitude and a longitude"),
        (json!({"accuracy_m": 0}), "accuracy_m 0 is not above 0"),
        (json!({"country": "pl"}), "country \"pl\" is not an ISO"),
        (json!({"country": "DE"}), "50.06, 19.94 is in PL, not DE"),
        (json!({"lat": 0, "lon": -30}), "0, -30 is in no country, not PL"),
        (json!({"file": "../p001.jpg"}), "../p001.jpg is outside the corpus"),
        (json!({"file": "/etc/hostname"}), "/etc/hostname is outside the corpus"),
        (json!({"file": "photos/p002.jpg"}), "photos/p002.jpg is missing"),
        (json!({"reference_chain": "chains/p001.md"}), "chains/p001.md is missing"),
        (json!({"note": "x"}), "unknown field `note`"),
    ] {
        let found = changed(fields.clone());
        assert!(found.iter().any(|p| p.contains(want)), "{fields}: {found:?}");
    }
}

#[test]
fn geo021_the_country_has_a_margin_at_borders() {
    // The middle of the bridge between Słubice and Frankfurt (Oder).
    for country in ["PL", "DE"] {
        assert_eq!(
            changed(json!({"lat": 52.3487, "lon": 14.5545, "country": country})),
            Vec::<String>::new()
        );
    }
}

#[test]
fn geo021_a_photo_that_gives_its_position_away_is_refused() {
    let found = |photo: &[u8]| problems(corpus(&[line()], photo).path());
    let gps = ["manifest.jsonl line 1 (p001): photos/p001.jpg still carries GPS coordinates; strip them"];
    assert_eq!(found(&with_app1(&exif(0x8825, 4))), gps);
    assert_eq!(found(&with_app1(b"http://ns.adobe.com/xap/1.0/\0<x exif:GPSLatitude=\"50,3N\"/>")), gps);
    // An empty GPS block and other EXIF give nothing away.
    assert_eq!(found(&with_app1(&exif(0x8825, 0))), Vec::<String>::new());
    assert_eq!(found(&with_app1(&exif(0x8769, 4))), Vec::<String>::new());
    assert!(found(b"not an image")[0].contains("not a readable JPEG, PNG or WebP"));
    assert!(found(b"")[0].contains("photos/p001.jpg is empty"));
}

#[test]
fn geo021_files_that_belong_to_no_photo_are_refused() {
    let dir = corpus(&[line(), line()], &jpeg());
    std::fs::write(dir.path().join("photos/p009.jpg"), jpeg()).unwrap();
    std::fs::create_dir_all(dir.path().join("fixtures/p009")).unwrap();
    std::fs::create_dir_all(dir.path().join("fixtures/p001")).unwrap();
    assert_eq!(
        problems(dir.path()),
        [
            "manifest.jsonl line 2 (p001): id used twice",
            "manifest.jsonl line 2 (p001): photos/p001.jpg is listed twice",
            "photos/p009.jpg: not in manifest.jsonl",
            "fixtures/p009: not the folder of an id in manifest.jsonl",
        ]
    );
    let empty = corpus(&[], &jpeg());
    std::fs::remove_file(empty.path().join("photos/p001.jpg")).unwrap();
    assert!(problems(empty.path())[0].ends_with("lists no photos"));
}

#[test]
fn geo021_the_fingerprint_follows_photos_and_positions_only() {
    let dir = corpus(&[line()], &jpeg());
    let of = || fingerprint(dir.path(), &load(dir.path()).unwrap()).unwrap();
    let before = of();
    std::fs::create_dir_all(dir.path().join("fixtures/p001")).unwrap();
    assert_eq!(of(), before);
    let mut moved = line();
    moved["lat"] = json!(50.07);
    std::fs::write(dir.path().join("manifest.jsonl"), moved.to_string()).unwrap();
    assert_ne!(of(), before);
}
