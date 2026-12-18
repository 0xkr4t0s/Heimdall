//! The replay against a stand-in server on loopback (no network, no Python).
//!
//! The stand-in answers the bundled recording back, exchange by exchange, with ids, timestamps and
//! tokens of its own, and refuses any request that is not the recorded one with its own values
//! filled in. A clean replay against it shows the harness follows a whole sitting; a stand-in that
//! is told to answer one exchange differently shows each kind of difference is found and named.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::Response;
use heimdall_contract::{Exchange, Json, Outcome, Recording, Replay, Report, RequestBody, ResponseBody};
use pretty_assertions::assert_eq;
use sha2::{Digest as _, Sha256};

/// A made-up secret (RFC 6238's test key).
const SECRET: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";

/// What the stand-in is about to answer; a test may change it.
struct Planned {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

type Change = Box<dyn Fn(&str, u32, &mut Planned) + Send + Sync>;

struct StandIn {
    exchanges: Vec<Exchange>,
    /// The stand-in's own value of each variable, made when it first answers with it.
    values: BTreeMap<String, String>,
    /// The files uploaded so far, by digest, so a download can be answered.
    files: BTreeMap<String, Vec<u8>>,
    next: usize,
    /// How often the current exchange was asked.
    asked: u32,
    /// Asks of a polled exchange that are answered "not yet" before the recorded answer.
    not_yet: u32,
    refused: Vec<String>,
    change: Change,
}

impl StandIn {
    fn value(&mut self, name: &str) -> String {
        let n = self.values.len() + 1;
        let kind = name.split(':').next().unwrap();
        let fresh = match kind {
            "id" => format!("01HSTAND{n:018}"),
            "str" => format!("stand-in.value_{n}"),
            "int" => (1000 + n).to_string(),
            "timez" => format!("2031-02-03T04:05:06.{n:06}Z"),
            "timeo" => format!("2031-02-03T04:05:06.{n:06}+00:00"),
            "timen" => format!("2031-02-03T04:05:06.{n:06}"),
            other => panic!("unknown variable kind {other}"),
        };
        self.values.entry(name.to_owned()).or_insert(fresh).clone()
    }

    /// A recorded text with this server's values. `lenient` is for requests: an unknown variable
    /// there is a fault of the recording, not something to invent.
    fn text(&mut self, template: &str) -> String {
        let mut out = String::new();
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            let close = open + rest[open..].find("}}").unwrap();
            out.push_str(&rest[..open]);
            let inner = &rest[open + 2..close];
            out.push_str(&match inner {
                "any-int" => "12".to_owned(),
                "any-float" => "0.5".to_owned(),
                "any-timez" => "2031-02-03T00:00:00Z".to_owned(),
                "http-date" => "Mon, 03 Feb 2031 04:05:06 GMT".to_owned(),
                "totp" => "{{totp}}".to_owned(),
                named => self.value(named),
            });
            rest = &rest[close + 2..];
        }
        out.push_str(rest);
        out
    }

    fn json(&mut self, json: &Json) -> Json {
        match json {
            Json::String(template) => {
                let number =
                    ["{{int:", "{{any-int}}", "{{any-float}}"].iter().any(|p| template.starts_with(p));
                let text = self.text(template);
                if number && template.ends_with("}}") { Json::Number(text) } else { Json::String(text) }
            }
            Json::Array(items) => Json::Array(items.iter().map(|v| self.json(v)).collect()),
            Json::Object(pairs) => {
                Json::Object(pairs.iter().map(|(k, v)| (self.text(k), self.json(v))).collect())
            }
            other => other.clone(),
        }
    }

    /// Why the request is not the recorded one, if it isn't.
    fn check(
        &mut self,
        exchange: &Exchange,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<String> {
        let recorded = &exchange.request;
        if method.as_str() != recorded.method {
            return Some(format!("method {method}"));
        }
        let path = self.text(&recorded.path);
        if uri.path() != path {
            return Some(format!("path {} for {path}", uri.path()));
        }
        // Compared decoded: how a client encodes a query is its own business.
        let sent: Vec<(String, String)> = decode_query(uri.query().unwrap_or(""));
        let wanted: Vec<(String, String)> =
            recorded.query.iter().map(|(k, v)| (k.clone(), self.text(v))).collect();
        if sent != wanted {
            return Some(format!("query {sent:?} for {wanted:?}"));
        }
        for (name, value) in &recorded.headers {
            let wanted = self.text(value);
            let sent = headers.get(name).and_then(|v| v.to_str().ok());
            if sent != Some(wanted.as_str()) {
                return Some(format!("header {name}: {sent:?} for {wanted:?}"));
            }
        }
        if recorded.headers.iter().all(|(n, _)| n != "cookie") && headers.contains_key("cookie") {
            return Some("a cookie the recording does not send".to_owned());
        }
        match &recorded.body {
            RequestBody::None => body.is_empty().then_some(()).is_none().then(|| "a body".to_owned()),
            RequestBody::Bytes(bytes) => (bytes != body).then(|| "other bytes".to_owned()),
            RequestBody::Text(text) => (self.text(text).as_bytes() != body).then(|| "other text".to_owned()),
            RequestBody::Json(json) => {
                let wanted = self.json(json).to_string();
                let sent = String::from_utf8_lossy(body);
                // The authenticator code is the one thing the stand-in can't predict: six digits.
                let ok = match wanted.split_once("{{totp}}") {
                    Some((before, after)) => {
                        let code = sent.strip_prefix(before).and_then(|rest| rest.strip_suffix(after));
                        code.is_some_and(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))
                    }
                    None => wanted == sent,
                };
                (!ok).then(|| format!("body {sent} for {wanted}"))
            }
        }
    }

    fn answer(&mut self, exchange: &Exchange) -> Planned {
        let recorded = &exchange.response;
        let headers = recorded.headers.iter().map(|(n, v)| (n.clone(), self.text(v))).collect();
        let body = match &recorded.body {
            ResponseBody::None => Vec::new(),
            ResponseBody::Json(json) => self.json(json).to_string().into_bytes(),
            ResponseBody::Text(text) => self.text(text).into_bytes(),
            ResponseBody::Bytes { sha256, .. } => {
                self.files.get(sha256).expect("the file was uploaded earlier").clone()
            }
            ResponseBody::Sse(events) => {
                let mut stream = String::from(": keep-alive\n\n");
                for event in events {
                    for (name, value) in &event.fields {
                        stream.push_str(&format!("{name}: {}\n", self.text(value)));
                    }
                    if let Some(data) = &event.data {
                        stream.push_str(&format!("data: {}\n", self.json(data)));
                    }
                    stream.push('\n');
                }
                stream.into_bytes()
            }
        };
        Planned { status: recorded.status, headers, body }
    }
}

fn decode_query(query: &str) -> Vec<(String, String)> {
    fn decode(text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' => {
                    out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap());
                    i += 2;
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8(out).unwrap()
    }
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

/// The files inside a multipart upload, so the stand-in can serve them back.
fn uploaded_files(body: &[u8]) -> Vec<Vec<u8>> {
    let boundary = b"\r\n--heimdall-contract-boundary";
    let mut files = Vec::new();
    let mut rest = body;
    while let Some(start) = find(rest, b"\r\n\r\n") {
        let content = &rest[start + 4..];
        let Some(end) = find(content, boundary) else { break };
        files.push(content[..end].to_vec());
        rest = &content[end..];
    }
    files
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn handle(
    State(state): State<Arc<Mutex<StandIn>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut server = state.lock().unwrap();
    let plain = |status: u16, text: String| Response::builder().status(status).body(text.into()).unwrap();
    let Some(exchange) = server.exchanges.get(server.next).cloned() else {
        return plain(599, "the recording is over".to_owned());
    };
    if let Some(why) = server.check(&exchange, &method, &uri, &headers, &body) {
        server.refused.push(format!("{}: {why}", exchange.name));
        return plain(599, format!("not the recorded request: {why}"));
    }
    for file in uploaded_files(&body) {
        server.files.insert(hex::encode(Sha256::digest(&file)), file);
    }
    server.asked += 1;
    if exchange.poll && server.asked <= server.not_yet {
        return plain(200, r#"{"status":"running","runs":[{"status":"queued"}]}"#.to_owned());
    }
    let mut planned = server.answer(&exchange);
    (server.change)(&exchange.name, server.asked, &mut planned);
    server.next += 1;
    server.asked = 0;
    let mut response = Response::builder().status(StatusCode::from_u16(planned.status).unwrap());
    for (name, value) in &planned.headers {
        response = response
            .header(HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap());
    }
    response.body(planned.body.into()).unwrap()
}

struct Served {
    base_url: String,
    state: Arc<Mutex<StandIn>>,
}

async fn stand_in(not_yet: u32, change: Change) -> Served {
    let recording = Recording::bundled().unwrap();
    let state = Arc::new(Mutex::new(StandIn {
        exchanges: recording.exchanges,
        values: BTreeMap::new(),
        files: BTreeMap::new(),
        next: 0,
        asked: 0,
        not_yet,
        refused: Vec::new(),
        change,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(handle).with_state(state.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Served { base_url, state }
}

fn replay(served: &Served) -> Replay {
    Replay::new(Recording::bundled().unwrap(), &served.base_url)
        .unwrap()
        .poll_interval(Duration::from_millis(5))
}

/// The lines of the report for one exchange.
fn differences(report: &Report, name: &str) -> Vec<String> {
    match &report.exchanges.iter().find(|e| e.name == name).unwrap().outcome {
        Outcome::Differs(differences) => differences.iter().map(ToString::to_string).collect(),
        other => vec![format!("{other:?}")],
    }
}

fn replace(planned: &mut Planned, from: &str, to: &str) {
    let text = String::from_utf8(planned.body.clone()).unwrap();
    assert!(text.contains(from), "{from} is not in {text}");
    planned.body = text.replacen(from, to, 1).into_bytes();
}

/// Replays against a stand-in that changes the answer of one exchange, and returns the report
/// after checking that no other exchange was touched by it.
async fn replay_with(name: &'static str, change: fn(&mut Planned)) -> Report {
    let served = stand_in(
        0,
        Box::new(move |exchange, _, planned| {
            if exchange == name {
                change(planned)
            }
        }),
    )
    .await;
    let report = replay(&served).totp_secret(SECRET).unwrap().run().await.unwrap();
    let others: Vec<&str> = report.problems().filter(|e| e.name != name).map(|e| e.name.as_str()).collect();
    assert_eq!(others, Vec::<&str>::new(), "{report}");
    report
}

#[tokio::test]
async fn the_whole_recording_replays_cleanly_against_a_server_with_ids_of_its_own() {
    let served = stand_in(0, Box::new(|_, _, _| {})).await;
    let report = replay(&served).totp_secret(SECRET).unwrap().run().await.unwrap();
    assert!(report.is_clean(), "{report}");
    let server = served.state.lock().unwrap();
    // Every request was the recorded one with the server's own values, in order, to the last.
    assert_eq!(server.refused, Vec::<String>::new());
    assert_eq!(server.next, server.exchanges.len());
    assert!(server.values.len() > 200);
    assert_eq!(report.exchanges.len(), server.exchanges.len());
    assert!(report.exchanges.iter().all(|e| e.attempts == 1));
    assert!(
        report
            .to_string()
            .starts_with(&format!("{0} exchanges: {0} as recorded, 0 differ", report.exchanges.len()))
    );
    assert!(report.into_result().is_ok());
}

#[tokio::test]
async fn an_exchange_that_waits_for_a_job_asks_again_until_the_answer_is_the_recorded_one() {
    let served = stand_in(3, Box::new(|_, _, _| {})).await;
    let report = replay(&served).totp_secret(SECRET).unwrap().run().await.unwrap();
    assert!(report.is_clean(), "{report}");
    let polled = report.exchanges.iter().find(|e| e.name == "jobs/get-finished").unwrap();
    assert_eq!(polled.attempts, 4);
    // Only exchanges the recording marks are asked again.
    let once = report.exchanges.iter().find(|e| e.name == "jobs/create").unwrap();
    assert_eq!(once.attempts, 1);
}

#[tokio::test]
async fn a_job_that_never_finishes_is_a_difference_once_the_wait_is_over() {
    let served = stand_in(u32::MAX, Box::new(|_, _, _| {})).await;
    let replay = replay(&served).totp_secret(SECRET).unwrap().poll_timeout(Duration::from_millis(60));
    let report = replay.run().await.unwrap();
    let stuck = report.problems().next().unwrap();
    assert_eq!(stuck.name, "jobs/get-finished");
    assert!(stuck.attempts > 2, "{} attempts", stuck.attempts);
    let lines = differences(&report, "jobs/get-finished");
    assert!(
        lines.contains(&"value at $.status: recorded \"succeeded\", got \"running\"".to_owned()),
        "{lines:?}"
    );
    // The stand-in is still on that exchange, so what follows is refused, and whatever needs the
    // ids that answer never gave is skipped with the reason.
    let next = report.exchanges.iter().find(|e| e.name == "jobs/events").unwrap();
    assert!(
        matches!(&next.outcome, Outcome::Differs(d) if d[0].to_string() == "status at status: recorded 200, got 599")
    );
    let skipped = report.exchanges.iter().find(|e| e.name == "jobs/resume-not-waiting").unwrap();
    assert_eq!(skipped.attempts, 0);
    assert!(
        matches!(&skipped.outcome, Outcome::Skipped(why) if why.starts_with("needs {{id:") && why.ends_with("from an earlier answer")),
        "{skipped:?}"
    );
}

#[tokio::test]
async fn a_changed_status_header_or_body_is_found_and_named() {
    let report = replay_with("health", |planned| planned.status = 503).await;
    assert_eq!(differences(&report, "health"), ["status at status: recorded 200, got 503"]);

    let report =
        replay_with("auth/me", |planned| planned.headers.retain(|(name, _)| name != "x-frame-options")).await;
    assert_eq!(
        differences(&report, "auth/me"),
        ["header at header x-frame-options: recorded \"DENY\", got nothing"]
    );

    let report = replay_with("cases/get-missing", |planned| {
        let header = planned.headers.iter_mut().find(|(name, _)| name == "content-type").unwrap();
        header.1 = "application/json".to_owned();
    })
    .await;
    assert_eq!(
        differences(&report, "cases/get-missing"),
        ["header at header content-type: recorded \"application/problem+json\", got [\"application/json\"]"]
    );

    let report = replay_with("cases/get", |planned| replace(planned, "\"llm_policy\":\"hosted\",", "")).await;
    assert_eq!(
        differences(&report, "cases/get"),
        ["missing key at $.llm_policy: recorded \"hosted\", got nothing"]
    );

    let report = replay_with("notes/list", |planned| {
        replace(planned, "\"next_cursor\":null", "\"next_cursor\":null,\"total\":2")
    })
    .await;
    assert_eq!(differences(&report, "notes/list"), ["unexpected key at $.total: recorded nothing, got 2"]);

    let report = replay_with("cases/list", |planned| planned.body = b"<html>".to_vec()).await;
    assert_eq!(differences(&report, "cases/list"), ["body at body: recorded JSON, got \"<html>\""]);
}

#[tokio::test]
async fn a_number_written_another_way_is_found() {
    // The note from card R5: Rust's serialiser writes 1e-5 where Python wrote 0.00001.
    let report =
        replay_with("ai/limits-dollars-with-price", |planned| replace(planned, "0.00001", "1e-5")).await;
    assert_eq!(
        differences(&report, "ai/limits-dollars-with-price"),
        ["number written differently at $.limits.prices.claude-opus-5-5.input: recorded 0.00001, got 1e-5"]
    );
    let report = replay_with("ai/limits-dollars-with-price", |planned| {
        replace(planned, "\"day_usd\":5.0", "\"day_usd\":5")
    })
    .await;
    assert_eq!(
        differences(&report, "ai/limits-dollars-with-price"),
        ["number written differently at $.limits.day_usd: recorded 5.0, got 5"]
    );
}

#[tokio::test]
async fn an_id_or_a_time_that_changes_between_answers_or_loses_its_form_is_found() {
    // The case answers with another id than the one it was created with.
    let report = replay_with("cases/get", |planned| replace(planned, "01HSTAND", "01HSTAND9")).await;
    let lines = differences(&report, "cases/get");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("value at $.id: recorded \"01HSTAND0"), "{lines:?}");

    // `+00:00` where Python wrote `Z`.
    let report = replay_with("cases/get", |planned| {
        let text = String::from_utf8(planned.body.clone()).unwrap();
        planned.body = text.replace("Z\"", "+00:00\"").into_bytes();
    })
    .await;
    let lines = differences(&report, "cases/get");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].starts_with("value at $.created_at: recorded \"2031-02-03T04:05:06.")
            && lines[0].ends_with("+00:00\""),
        "{lines:?}"
    );

    // An event of the stream is missing.
    let report = replay_with("jobs/events", |planned| {
        let text = String::from_utf8(planned.body.clone()).unwrap();
        let last = text.trim_end().rfind("\n\n").unwrap();
        planned.body = text.as_bytes()[..last + 2].to_vec();
    })
    .await;
    let lines = differences(&report, "jobs/events");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("length at events: recorded "), "{lines:?}");

    // A stored file comes back changed.
    let report = replay_with("evidence/content-image", |planned| planned.body[20] ^= 1).await;
    let lines = differences(&report, "evidence/content-image");
    assert!(lines[0].starts_with("value at body: recorded 121 bytes, sha256 833676e8"), "{lines:?}");
}

#[tokio::test]
async fn without_the_totp_secret_the_sign_in_is_skipped_and_says_why() {
    let served = stand_in(0, Box::new(|_, _, _| {})).await;
    let report = replay(&served).run().await.unwrap();
    let outcome = |name: &str| report.exchanges.iter().find(|e| e.name == name).unwrap().outcome.clone();
    assert_eq!(outcome("health"), Outcome::Same);
    assert_eq!(outcome("auth/login-wrong-password"), Outcome::Same);
    assert_eq!(
        outcome("auth/login"),
        Outcome::Skipped("needs the operator's TOTP secret (Replay::totp_secret)".into())
    );
    assert_eq!(
        outcome("auth/me"),
        Outcome::Skipped("needs {{str:3}}, {{str:2}} from an earlier answer".into())
    );
    assert!(
        report
            .to_string()
            .contains("- auth/login (POST /api/auth/login)\n    skipped: needs the operator's TOTP secret")
    );
    assert!(report.into_result().is_err());
}

#[tokio::test]
async fn a_server_that_is_not_there_is_reported_not_raised() {
    // A port nothing listens on: bound, then released.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let replay = Replay::new(Recording::bundled().unwrap(), &base_url).unwrap().poll_timeout(Duration::ZERO);
    let report = replay.request_timeout(Duration::from_secs(2)).run().await.unwrap();
    assert!(!report.is_clean());
    assert!(
        matches!(&report.exchanges[0].outcome, Outcome::NoAnswer(why) if !why.contains("127.0.0.1")),
        "{:?}",
        report.exchanges[0]
    );
    assert!(report.exchanges.iter().all(|e| matches!(e.outcome, Outcome::NoAnswer(_) | Outcome::Skipped(_))));
}
