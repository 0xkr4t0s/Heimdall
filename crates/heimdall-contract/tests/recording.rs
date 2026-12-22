//! The bundled recording is whole: it covers every route of the Python API's OpenAPI document, a replay
//! can follow it from the first exchange to the last, and it holds what the port must not lose.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use heimdall_contract::{Json, Recording, RequestBody, ResponseBody};

/// `{{kind:n}}` variables in a text.
fn variables(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(close) = rest[open..].find("}}") else { break };
        let inner = &rest[open + 2..open + close];
        if inner.split_once(':').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            found.insert(inner.to_owned());
        }
        rest = &rest[open + close + 2..];
    }
    found
}

/// The document the Python API served, kept beside its recording. Routes added since are not in it.
fn openapi() -> Json {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/recording/openapi.json");
    Json::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// (method, path template, operation id) of every operation of the Python API.
fn operations() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for (template, methods) in openapi().get("paths").unwrap().as_object().unwrap() {
        for (method, operation) in methods.as_object().unwrap() {
            let id = operation.get("operationId").unwrap().as_str().unwrap();
            out.push((method.to_uppercase(), template.clone(), id.to_owned()));
        }
    }
    out
}

fn matches_template(template: &str, path: &str) -> bool {
    let (t, p): (Vec<&str>, Vec<&str>) = (template.split('/').collect(), path.split('/').collect());
    // `{glyph_range}.pbf` is a parameter with a suffix.
    t.len() == p.len()
        && t.iter().zip(&p).all(|(t, p)| match t.find('{') {
            Some(open) => {
                p.starts_with(&t[..open]) && p.ends_with(&t[t.find('}').unwrap() + 1..]) && !p.is_empty()
            }
            None => t == p,
        })
}

#[test]
fn every_route_of_the_python_api_is_recorded() {
    let recording = Recording::bundled().unwrap();
    let operations = operations();
    assert_eq!(operations.len(), 91);
    let mut seen: BTreeMap<String, BTreeSet<u16>> =
        operations.iter().map(|(_, _, id)| (id.clone(), BTreeSet::new())).collect();
    for exchange in &recording.exchanges {
        // The route a request reaches: fixed segments win over parameters, as in the router.
        let hit = operations
            .iter()
            .filter(|(method, template, _)| {
                *method == exchange.request.method && matches_template(template, &exchange.request.path)
            })
            .min_by_key(|(_, template, _)| template.matches('{').count());
        if let Some((_, _, id)) = hit {
            seen.get_mut(id).unwrap().insert(exchange.response.status);
        }
    }
    let unrecorded: Vec<&String> =
        seen.iter().filter(|(_, statuses)| statuses.is_empty()).map(|(id, _)| id).collect();
    assert!(unrecorded.is_empty(), "routes with no exchange: {unrecorded:?}");
    // The recorder's own summary says the same.
    let summary: BTreeMap<String, BTreeSet<u16>> = recording
        .coverage
        .iter()
        .map(|(id, statuses)| (id.clone(), statuses.iter().copied().collect()))
        .collect();
    assert_eq!(summary, seen);
    // Most routes are recorded succeeding; the rest need an LLM, a browser, a search run or map files.
    let succeeded = seen.values().filter(|statuses| statuses.iter().any(|s| (200..300).contains(s))).count();
    assert_eq!(succeeded, 76, "routes recorded with a 2xx answer");
}

#[test]
fn the_answers_a_client_meets_are_all_there() {
    let recording = Recording::bundled().unwrap();
    assert!(recording.exchanges.len() >= 340);
    let statuses: BTreeSet<u16> = recording.exchanges.iter().map(|e| e.response.status).collect();
    assert_eq!(statuses.into_iter().collect::<Vec<_>>(), [200, 201, 202, 204, 400, 401, 403, 404, 409, 422]);
    let names: BTreeSet<&str> = recording.exchanges.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names.len(), recording.exchanges.len(), "exchange names are unique");
    assert_eq!(
        (recording.operator.username.as_str(), recording.exchanges[0].name.as_str()),
        ("operator", "health")
    );
    // An event stream, a file by digest, an upload, and exchanges that wait for a job.
    assert!(
        recording
            .exchanges
            .iter()
            .any(|e| matches!(&e.response.body, ResponseBody::Sse(events) if events.len() > 5))
    );
    assert!(recording.exchanges.iter().any(|e| matches!(e.response.body, ResponseBody::Bytes { .. })));
    assert!(recording.exchanges.iter().any(|e| matches!(e.request.body, RequestBody::Bytes(_))));
    assert!(recording.exchanges.iter().filter(|e| e.poll).count() >= 8);
}

#[test]
fn a_request_only_uses_variables_an_earlier_answer_gave() {
    let recording = Recording::bundled().unwrap();
    let mut known = BTreeSet::new();
    for exchange in &recording.exchanges {
        let request = &exchange.request;
        let mut used = variables(&request.path);
        for (key, value) in request.query.iter().chain(&request.headers) {
            used.extend(variables(key));
            used.extend(variables(value));
        }
        match &request.body {
            RequestBody::Json(json) => used.extend(variables(&json.to_string())),
            RequestBody::Text(text) => used.extend(variables(text)),
            RequestBody::None | RequestBody::Bytes(_) => {}
        }
        let unknown: Vec<&String> = used.difference(&known).collect();
        assert!(unknown.is_empty(), "{}: {unknown:?} is used before any answer gave it", exchange.name);
        let response = &exchange.response;
        for (_, value) in &response.headers {
            known.extend(variables(value));
        }
        match &response.body {
            ResponseBody::Json(json) => known.extend(variables(&json.to_string())),
            ResponseBody::Text(text) => known.extend(variables(text)),
            ResponseBody::Sse(events) => {
                for event in events {
                    event.fields.iter().for_each(|(_, v)| known.extend(variables(v)));
                    event.data.iter().for_each(|d| known.extend(variables(&d.to_string())));
                }
            }
            ResponseBody::None | ResponseBody::Bytes { .. } => {}
        }
    }
    assert!(known.len() > 200, "{} variables", known.len());
}

/// Python writes a float two ways (card R5's finding): `json.dumps` gives `1e-05`, a pydantic
/// response model gives `0.00001`. The recording keeps the answer's form, so a port that writes
/// `1e-5` is caught.
#[test]
fn the_recording_keeps_how_python_wrote_each_number() {
    let recording = Recording::bundled().unwrap();
    let exchange = recording.exchanges.iter().find(|e| e.name == "ai/limits-dollars-with-price").unwrap();
    let ResponseBody::Json(body) = &exchange.response.body else { panic!("not JSON") };
    let price = body.get("limits").unwrap().get("prices").unwrap().get("claude-opus-5-5").unwrap();
    assert_eq!(price.get("input"), Some(&Json::Number("0.00001".into())));
    assert_eq!(price.get("output"), Some(&Json::Number("0.00005".into())));
    assert_eq!(body.get("limits").unwrap().get("case_usd"), Some(&Json::Number("0.5".into())));
    assert_eq!(body.get("limits").unwrap().get("day_usd"), Some(&Json::Number("5.0".into())));
    // A search rank is a float32 widened to a double: every digit is the contract.
    let text = include_str!("../recording/api.json");
    assert!(text.contains("\"rank\": 0.1666666716337204"));
}

/// NFR-008: nothing in the recording is a real credential. The password is the made-up one of the
/// integration tests, tokens are variables, and the key sent to the settings route says what it is.
#[test]
fn nfr008_the_recording_holds_no_secret() {
    let recording = Recording::bundled().unwrap();
    assert_eq!(recording.operator.password, "correct horse battery staple");
    let text = include_str!("../recording/api.json");
    for marker in ["sk-ant-", "BEGIN ", "heimdall_session=ey", "@gmail.com"] {
        assert!(!text.contains(marker), "{marker}");
    }
    for exchange in &recording.exchanges {
        for (name, value) in exchange.request.headers.iter().chain(&exchange.response.headers) {
            if name == "set-cookie" || name == "x-csrf-token" {
                let made_up = value == "nope" || value.contains("{{str:") || value.contains("=\"\";");
                assert!(made_up, "{}: {name}: {value}", exchange.name);
            }
        }
    }
}
