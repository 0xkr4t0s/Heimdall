//! `mimetypes.guess_type` on file names, against Python 3.12's answers (`fixtures/mimetypes.json`).
#![allow(clippy::unwrap_used)]

use heimdall_api::mimetypes::guess_type;
use serde_json::Value;

#[test]
fn guesses_types_as_python() {
    let fixture: Vec<Value> = serde_json::from_str(include_str!("fixtures/mimetypes.json")).unwrap();
    for case in &fixture {
        let name = case["name"].as_str().unwrap();
        let want = (case["type"].as_str().map(str::to_owned), case["encoding"].as_str().map(str::to_owned));
        assert_eq!(guess_type(name), want, "{name}");
    }
}
