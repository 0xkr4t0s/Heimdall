#![allow(clippy::unwrap_used)]
//! Parity with the Python reference, from fixtures it wrote (`scripts/rust_parity/evidence_fixtures.py`):
//! search text (CORE-007), file types, the download's headers and ranges, list cursors, and the
//! routes' part of the OpenAPI document.

use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use heimdall_evidence::file_response::{
    RangeOutcome, content_disposition, etag, last_modified, multipart_length, parse_range_header,
    part_header, py_mtime,
};
use heimdall_evidence::text::{MAX_TEXT_BYTES, MAX_TEXT_CHARS, html_text, searchable_text, vtt_text};
use heimdall_evidence::{mime, routes};
use pretty_assertions::assert_eq;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn bytes(value: &Value) -> Vec<u8> {
    STANDARD.decode(value.as_str().unwrap()).unwrap()
}

#[test]
fn core007_html_text_matches_python() {
    let f = fixture("text.json");
    let cases = f["html"].as_array().unwrap();
    assert!(cases.len() > 700);
    let mut wrong = Vec::new();
    for case in cases {
        let input = case["input"].as_str().unwrap();
        if html_text(input) != case["text"].as_str().unwrap() {
            wrong.push(input.to_owned());
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ, first: {:?}", wrong.len(), cases.len(), wrong.first());
}

#[test]
fn core007_vtt_text_matches_python() {
    let f = fixture("text.json");
    let cases = f["vtt"].as_array().unwrap();
    for case in cases {
        let input = case["input"].as_str().unwrap();
        assert_eq!(vtt_text(input), case["text"].as_str().unwrap(), "{input:?}");
    }
}

#[test]
fn core007_searchable_text_matches_python() {
    let f = fixture("text.json");
    assert_eq!(f["max_text_bytes"], MAX_TEXT_BYTES);
    assert_eq!(f["max_text_chars"], MAX_TEXT_CHARS);
    for case in f["searchable"].as_array().unwrap() {
        let mime = case["mime"].as_str().unwrap();
        if let Some(data) = case.get("data") {
            let data = bytes(data);
            assert_eq!(
                searchable_text(mime, &data).as_deref(),
                case["text"].as_str(),
                "{mime} {:?}",
                String::from_utf8_lossy(&data)
            );
        } else {
            let unit = bytes(&case["repeat"]);
            let mut data = unit.repeat(usize::try_from(case["times"].as_u64().unwrap()).unwrap());
            data.extend(bytes(&case["tail"]));
            let text = searchable_text(mime, &data);
            let digest = text.as_ref().map(|t| hex::encode(Sha256::digest(t.as_bytes())));
            assert_eq!(digest.as_deref(), case["text_sha256"].as_str(), "{mime} x{}", case["times"]);
            assert_eq!(text.map(|t| t.chars().count() as u64), case["text_chars"].as_u64());
        }
    }
}

#[test]
fn evd002_file_types_match_python_magic() {
    let f = fixture("mime.json");
    let dir = tempfile::tempdir().unwrap();
    for sample in f["samples"].as_array().unwrap() {
        let name = sample["name"].as_str().unwrap();
        let data = bytes(&sample["data"]);
        assert_eq!(
            mime::sniff_mime_bytes(&data).unwrap(),
            sample["from_bytes"].as_str().unwrap(),
            "{name} (bytes)"
        );
        let path = dir.path().join("sample");
        std::fs::write(&path, &data).unwrap();
        assert_eq!(mime::sniff_mime(&path).unwrap(), sample["from_file"].as_str().unwrap(), "{name} (file)");
    }
    assert!(mime::sniff_mime(&dir.path().join("missing")).is_err());
}

#[test]
fn range_headers_read_as_starlette_reads_them() {
    let f = fixture("http.json");
    assert_eq!(f["max_ranges"], 100);
    for case in f["ranges"].as_array().unwrap() {
        let header = case["header"].as_str().unwrap();
        let size = case["size"].as_u64().unwrap();
        let expected = match case["status"].as_u64().unwrap() {
            200 => RangeOutcome::Ranges(
                case["ranges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| (r[0].as_u64().unwrap(), r[1].as_u64().unwrap()))
                    .collect(),
            ),
            400 => {
                let body = case["body"].as_str().unwrap();
                let RangeOutcome::Malformed(text) = parse_range_header(header, size) else {
                    panic!("{header:?} on {size} bytes should be malformed");
                };
                assert_eq!(text, body, "{header:?}");
                continue;
            }
            416 => {
                assert_eq!(case["content_range"].as_str().unwrap(), format!("bytes */{size}"));
                RangeOutcome::NotSatisfiable
            }
            other => panic!("status {other}"),
        };
        assert_eq!(parse_range_header(header, size), expected, "{header:?} on {size} bytes");
    }
}

#[test]
fn multipart_ranges_have_starlettes_length_and_part_headers() {
    let f = fixture("http.json");
    for case in f["multipart"].as_array().unwrap() {
        let ranges: Vec<(u64, u64)> = case["ranges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r[0].as_u64().unwrap(), r[1].as_u64().unwrap()))
            .collect();
        let (boundary, ctype, size) = (
            case["boundary"].as_str().unwrap(),
            case["content_type"].as_str().unwrap(),
            case["size"].as_u64().unwrap(),
        );
        assert_eq!(
            multipart_length(&ranges, boundary, ctype, size),
            case["content_length"].as_u64().unwrap()
        );
        assert_eq!(
            part_header(boundary, ctype, ranges[0].0, ranges[0].1, size),
            case["first_part_header"].as_str().unwrap()
        );
    }
}

#[test]
fn downloads_are_named_and_stamped_as_starlette_does() {
    let f = fixture("http.json");
    for case in f["content_disposition"].as_array().unwrap() {
        let (name, kind) = (case["name"].as_str().unwrap(), case["kind"].as_str().unwrap());
        assert_eq!(content_disposition(kind, name), case["header"].as_str().unwrap(), "{name:?}");
    }
    for case in f["stamps"].as_array().unwrap() {
        let mtime = py_mtime(i128::from(case["mtime_ns"].as_i64().unwrap()));
        let size = case["size"].as_u64().unwrap();
        assert_eq!(last_modified(mtime), case["last_modified"].as_str().unwrap(), "{case}");
        assert_eq!(etag(mtime, size), case["etag"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn list_cursors_are_written_and_read_as_python_does() {
    let f = fixture("http.json");
    for case in f["cursors"]["encode"].as_array().unwrap() {
        let at = time::OffsetDateTime::parse(
            case["captured_at"].as_str().unwrap(),
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let item = heimdall_evidence::EvidenceItem {
            sha256: case["sha256"].as_str().unwrap().to_owned(),
            case_id: String::new(),
            size: 0,
            mime: String::new(),
            original_name: None,
            captured_at: at,
            source_url: None,
            origin: String::new(),
            adapter: None,
            adapter_version: None,
            run_id: None,
            derived_from_sha256: None,
            transform: None,
            phash: None,
            archive_urls: Value::Null,
            deleted_at: None,
            tombstone_reason: None,
        };
        assert_eq!(routes::encode_cursor(&item), case["cursor"].as_str().unwrap());
    }
    for case in f["cursors"]["decode"].as_array().unwrap() {
        let cursor = case["cursor"].as_str().unwrap();
        let decoded = routes::decode_cursor(cursor);
        match case.get("error") {
            Some(_) => assert_eq!(decoded, None, "{cursor:?} should be refused ({})", case["error"]),
            None => {
                let (at, sha) = decoded.unwrap_or_else(|| panic!("{cursor:?} should read"));
                let expected = case["captured_at"].as_str().unwrap();
                let expected = time::OffsetDateTime::parse(
                    &if case["aware"].as_bool().unwrap() {
                        expected.to_owned()
                    } else {
                        format!("{expected}+00:00")
                    },
                    &time::format_description::well_known::Rfc3339,
                )
                .unwrap();
                assert_eq!(at, expected, "{cursor:?}");
                assert_eq!(sha, case["sha256"].as_str().unwrap());
            }
        }
    }
}

#[test]
fn the_openapi_part_is_the_frozen_documents() {
    let frozen: Value = serde_json::from_str(include_str!("../../../frontend/src/api/openapi.json")).unwrap();
    let ours = routes::openapi();
    let paths = ours["paths"].as_object().unwrap();
    assert_eq!(paths.len(), 8);
    for (path, item) in paths {
        assert_eq!(item, &frozen["paths"][path], "{path}");
    }
    for (name, schema) in ours["components"]["schemas"].as_object().unwrap() {
        assert_eq!(schema, &frozen["components"]["schemas"][name], "{name}");
    }
}
