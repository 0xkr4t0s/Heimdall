//! How an answer is held against the recorded one.
//!
//! Objects are compared by key, not by key order. Lists are compared in order. Text is compared
//! exactly, apart from variables. Numbers are compared as they are written: `1e-5` where the
//! recording has `1e-05` is a difference of its own kind, so it reads as what it is.

use std::fmt;

use sha2::{Digest as _, Sha256};

use crate::json::Json;
use crate::recording::{Response, ResponseBody, SseEvent};
use crate::vars::{Kind, Token, Vars, tokens};

/// What kind of difference it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DifferenceKind {
    Status,
    Header,
    /// A value, or its JSON type, is not the recorded one.
    Value,
    /// The same number, written another way (`1e-5` for `1e-05`, `1` for `1.0`).
    NumberForm,
    MissingKey,
    UnexpectedKey,
    /// A list or an event stream has another length.
    Length,
    /// The body can't be read as what the recording has there (JSON, an event stream, nothing).
    Body,
}

/// One place where the answer is not the recorded one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub kind: DifferenceKind,
    /// `status`, `header set-cookie`, or a path into the body such as `$.items[0].created_at`.
    pub at: String,
    /// The recorded value, with the variables known so far filled in.
    pub expected: String,
    pub actual: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            DifferenceKind::Status => "status",
            DifferenceKind::Header => "header",
            DifferenceKind::Value => "value",
            DifferenceKind::NumberForm => "number written differently",
            DifferenceKind::MissingKey => "missing key",
            DifferenceKind::UnexpectedKey => "unexpected key",
            DifferenceKind::Length => "length",
            DifferenceKind::Body => "body",
        };
        write!(f, "{what} at {}: recorded {}, got {}", self.at, self.expected, self.actual)
    }
}

/// The answer as the harness received it.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    /// Lower-case names, in the order received.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Longest value shown in a message; a whole adapter list helps nobody.
const SHOWN: usize = 300;

fn shorten(text: &str) -> String {
    if text.chars().count() <= SHOWN {
        return text.to_owned();
    }
    let head: String = text.chars().take(SHOWN).collect();
    format!("{head}… ({} bytes)", text.len())
}

struct Comparison<'a> {
    vars: &'a mut Vars,
    out: Vec<Difference>,
}

impl Comparison<'_> {
    fn differ(&mut self, kind: DifferenceKind, at: &str, expected: &str, actual: &str) {
        self.out.push(Difference {
            kind,
            at: at.to_owned(),
            expected: shorten(expected),
            actual: shorten(actual),
        });
    }

    fn text(&mut self, kind: DifferenceKind, at: &str, expected: &str, actual: &str) {
        if let Err(mismatch) = self.vars.match_text(expected, actual) {
            self.differ(kind, at, &format!("{:?}", mismatch.expected), &format!("{actual:?}"));
        }
    }

    fn json(&mut self, at: &str, expected: &Json, actual: &Json) {
        match (expected, actual) {
            (Json::String(template), Json::Number(written)) => self.number_variable(at, template, written),
            (Json::String(template), Json::String(text)) => {
                let number = matches!(
                    tokens(template).as_slice(),
                    [Token::Var { kind: Kind::Int | Kind::AnyInt | Kind::AnyFloat, .. }]
                );
                if number {
                    self.differ(DifferenceKind::Value, at, "a number", &format!("{text:?}"));
                } else {
                    self.text(DifferenceKind::Value, at, template, text);
                }
            }
            (Json::Number(a), Json::Number(b)) => {
                if a != b {
                    let same = matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(x), Ok(y)) if x == y);
                    let kind = if same { DifferenceKind::NumberForm } else { DifferenceKind::Value };
                    self.differ(kind, at, a, b);
                }
            }
            (Json::Array(a), Json::Array(b)) => {
                if a.len() != b.len() {
                    self.differ(
                        DifferenceKind::Length,
                        at,
                        &format!("{} items", a.len()),
                        &format!("{} items", b.len()),
                    );
                }
                for (i, (x, y)) in a.iter().zip(b).enumerate() {
                    self.json(&format!("{at}[{i}]"), x, y);
                }
            }
            (Json::Object(a), Json::Object(b)) => self.object(at, a, b),
            (a, b) if a == b => {}
            (a, b) => {
                self.differ(DifferenceKind::Value, at, &self.vars.describe(&a.to_string()), &b.to_string())
            }
        }
    }

    /// A recorded `"{{int:n}}"`, `"{{any-int}}"` or `"{{any-float}}"` stands for a JSON number.
    fn number_variable(&mut self, at: &str, template: &str, written: &str) {
        let whole = written.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        match tokens(template).as_slice() {
            [Token::Var { kind: Kind::Int, name: Some(name), .. }] => {
                match self.vars.get(name).map(str::to_owned) {
                    _ if !whole => self.differ(DifferenceKind::NumberForm, at, "a whole number", written),
                    Some(known) if known != written => {
                        self.differ(DifferenceKind::Value, at, &known, written)
                    }
                    Some(_) => {}
                    None => self.vars.set(name, written),
                }
            }
            [Token::Var { kind: Kind::AnyInt, .. }] if whole => {}
            [Token::Var { kind: Kind::AnyInt, .. }] => {
                self.differ(DifferenceKind::NumberForm, at, "a whole number", written);
            }
            // Python writes a float with a point or an exponent, always.
            [Token::Var { kind: Kind::AnyFloat, .. }] if !whole => {}
            [Token::Var { kind: Kind::AnyFloat, .. }] => {
                self.differ(DifferenceKind::NumberForm, at, "a number with a decimal point", written);
            }
            _ => self.differ(
                DifferenceKind::Value,
                at,
                &format!("{:?}", self.vars.describe(template)),
                written,
            ),
        }
    }

    fn object(&mut self, at: &str, expected: &[(String, Json)], actual: &[(String, Json)]) {
        let mut claimed = vec![false; actual.len()];
        let mut later: Vec<&(String, Json)> = Vec::new();
        for pair in expected {
            // A key that holds a variable this answer is the first to show is matched last, against
            // the keys nothing else claimed.
            let Ok(key) = self.vars.fill(&pair.0) else {
                later.push(pair);
                continue;
            };
            match actual.iter().position(|(k, _)| *k == key) {
                Some(i) => {
                    claimed[i] = true;
                    self.json(&format!("{at}.{key}"), &pair.1, &actual[i].1);
                }
                None => self.differ(
                    DifferenceKind::MissingKey,
                    &format!("{at}.{key}"),
                    &shorten(&pair.1.to_string()),
                    "nothing",
                ),
            }
        }
        for (template, value) in later {
            let found = (0..actual.len())
                .find(|&i| !claimed[i] && self.vars.clone().match_text(template, &actual[i].0).is_ok());
            match found {
                Some(i) => {
                    claimed[i] = true;
                    // Cannot fail: the same match just succeeded on a copy.
                    let _ = self.vars.match_text(template, &actual[i].0);
                    self.json(&format!("{at}.{}", actual[i].0), value, &actual[i].1);
                }
                None => self.differ(
                    DifferenceKind::MissingKey,
                    &format!("{at}.{template}"),
                    &shorten(&value.to_string()),
                    "nothing",
                ),
            }
        }
        for (i, (key, value)) in actual.iter().enumerate() {
            if !claimed[i] {
                self.differ(
                    DifferenceKind::UnexpectedKey,
                    &format!("{at}.{key}"),
                    "nothing",
                    &value.to_string(),
                );
            }
        }
    }

    fn headers(&mut self, expected: &[(String, String)], actual: &[(String, String)]) {
        let mut seen: Vec<&str> = Vec::new();
        for (name, _) in expected {
            if seen.contains(&name.as_str()) {
                continue;
            }
            seen.push(name);
            let wanted: Vec<&str> =
                expected.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect();
            let got: Vec<&str> = actual.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect();
            let mut claimed = vec![false; got.len()];
            let at = format!("header {name}");
            for template in &wanted {
                let found = (0..got.len())
                    .find(|&i| !claimed[i] && self.vars.clone().match_text(template, got[i]).is_ok());
                match found {
                    Some(i) => {
                        claimed[i] = true;
                        let _ = self.vars.match_text(template, got[i]);
                    }
                    None => {
                        let rest: Vec<&str> =
                            got.iter().zip(&claimed).filter(|(_, c)| !**c).map(|(v, _)| *v).collect();
                        let actual = if rest.is_empty() { "nothing".to_owned() } else { format!("{rest:?}") };
                        self.differ(
                            DifferenceKind::Header,
                            &at,
                            &format!("{:?}", self.vars.describe(template)),
                            &actual,
                        );
                    }
                }
            }
            if wanted.len() < got.len() && claimed.iter().filter(|c| **c).count() == wanted.len() {
                let extra: Vec<&str> =
                    got.iter().zip(&claimed).filter(|(_, c)| !**c).map(|(v, _)| *v).collect();
                self.differ(
                    DifferenceKind::Header,
                    &at,
                    &format!("{} of them", wanted.len()),
                    &format!("also {extra:?}"),
                );
            }
        }
        // A cookie nobody recorded is a change of contract even though other new headers are not.
        if !seen.contains(&"set-cookie") {
            for (_, value) in actual.iter().filter(|(n, _)| n == "set-cookie") {
                self.differ(DifferenceKind::Header, "header set-cookie", "nothing", &format!("{value:?}"));
            }
        }
    }

    fn body(&mut self, expected: &ResponseBody, actual: &[u8]) {
        let text = || String::from_utf8_lossy(actual).into_owned();
        match expected {
            ResponseBody::None => {
                if !actual.is_empty() {
                    self.differ(DifferenceKind::Body, "body", "no body", &text());
                }
            }
            ResponseBody::Json(expected) => match std::str::from_utf8(actual).ok().map(Json::parse) {
                Some(Ok(actual)) => self.json("$", expected, &actual),
                _ => self.differ(DifferenceKind::Body, "body", "JSON", &format!("{:?}", text())),
            },
            ResponseBody::Text(expected) => self.text(DifferenceKind::Value, "body", expected, &text()),
            ResponseBody::Sse(expected) => self.events(expected, &text()),
            ResponseBody::Bytes { sha256, size } => {
                let digest = hex::encode(Sha256::digest(actual));
                if *size != actual.len() as u64 || *sha256 != digest {
                    let expected = format!("{size} bytes, sha256 {sha256}");
                    self.differ(
                        DifferenceKind::Value,
                        "body",
                        &expected,
                        &format!("{} bytes, sha256 {digest}", actual.len()),
                    );
                }
            }
        }
    }

    fn events(&mut self, expected: &[SseEvent], stream: &str) {
        let actual = parse_sse(stream);
        if expected.len() != actual.len() {
            let (a, b) = (format!("{} events", expected.len()), format!("{} events", actual.len()));
            self.differ(DifferenceKind::Length, "events", &a, &b);
        }
        for (i, (want, got)) in expected.iter().zip(&actual).enumerate() {
            let at = format!("events[{i}]");
            let names = |fields: &[(String, String)]| {
                fields.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>().join(", ")
            };
            if names(&want.fields) != names(&got.fields) {
                self.differ(
                    DifferenceKind::Value,
                    &format!("{at} fields"),
                    &names(&want.fields),
                    &names(&got.fields),
                );
                continue;
            }
            for ((name, template), (_, value)) in want.fields.iter().zip(&got.fields) {
                self.text(DifferenceKind::Value, &format!("{at}.{name}"), template, value);
            }
            match (&want.data, &got.data) {
                (Some(want), Some(got)) => match Json::parse(got) {
                    Ok(got) => self.json(&format!("{at}.data"), want, &got),
                    Err(_) => {
                        self.differ(DifferenceKind::Body, &format!("{at}.data"), "JSON", &format!("{got:?}"))
                    }
                },
                (None, None) => {}
                (Some(_), None) => {
                    self.differ(DifferenceKind::MissingKey, &format!("{at}.data"), "data", "nothing")
                }
                (None, Some(got)) => {
                    self.differ(DifferenceKind::UnexpectedKey, &format!("{at}.data"), "nothing", got)
                }
            }
        }
    }
}

/// An event as received: its fields other than `data`, and the `data` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceivedEvent {
    pub fields: Vec<(String, String)>,
    pub data: Option<String>,
}

/// Reads a finished `text/event-stream`. Comment lines (keep-alives) are not events.
pub(crate) fn parse_sse(stream: &str) -> Vec<ReceivedEvent> {
    let stream = stream.replace("\r\n", "\n");
    let mut events = Vec::new();
    for block in stream.split("\n\n") {
        let mut event = ReceivedEvent { fields: Vec::new(), data: None };
        for line in block.split('\n').filter(|l| !l.is_empty() && !l.starts_with(':')) {
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            if name == "data" {
                // Several data lines are one value, joined by newlines.
                event.data = Some(match event.data.take() {
                    Some(mut data) => {
                        data.push('\n');
                        data.push_str(value);
                        data
                    }
                    None => value.to_owned(),
                });
            } else {
                event.fields.push((name.to_owned(), value.to_owned()));
            }
        }
        if !event.fields.is_empty() || event.data.is_some() {
            events.push(event);
        }
    }
    events
}

/// Every difference between the recorded response and the answer. Variables the answer shows for
/// the first time are learned into `vars`, also when other parts differ.
pub fn compare(expected: &Response, answer: &Answer, vars: &mut Vars) -> Vec<Difference> {
    let mut cmp = Comparison { vars, out: Vec::new() };
    if expected.status != answer.status {
        cmp.differ(
            DifferenceKind::Status,
            "status",
            &expected.status.to_string(),
            &answer.status.to_string(),
        );
    }
    cmp.headers(&expected.headers, &answer.headers);
    cmp.body(&expected.body, &answer.body);
    cmp.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, headers: &[(&str, &str)], body: ResponseBody) -> Response {
        Response {
            status,
            headers: headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect(),
            body,
        }
    }

    fn answer(status: u16, headers: &[(&str, &str)], body: &str) -> Answer {
        Answer {
            status,
            headers: headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    fn json_diff(expected: &str, actual: &str) -> Vec<String> {
        let expected = response(200, &[], ResponseBody::Json(Json::parse(expected).unwrap()));
        compare(&expected, &answer(200, &[], actual), &mut Vars::default())
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn the_same_answer_with_other_ids_and_key_order_is_clean() {
        let expected = r#"{"id":"{{id:1}}","again":"{{id:1}}","at":"{{timez:2}}","n":3,"ms":"{{any-int}}","nested":{"a":[1,2.5,null,true]}}"#;
        let actual = r#"{"nested":{"a":[1,2.5,null,true]},"ms":17,"n":3,"at":"2026-01-02T03:04:05.000006Z","again":"01MA50XHZ9YZJQMR1GW8ZRYAZQ","id":"01MA50XHZ9YZJQMR1GW8ZRYAZQ"}"#;
        assert_eq!(json_diff(expected, actual), Vec::<String>::new());
    }

    #[test]
    fn a_number_written_another_way_is_reported_as_that() {
        assert_eq!(
            json_diff(
                r#"{"price":0.00001,"stored":1e-05,"whole":1.0}"#,
                r#"{"price":1e-5,"stored":0.00001,"whole":1}"#
            ),
            [
                "number written differently at $.price: recorded 0.00001, got 1e-5",
                "number written differently at $.stored: recorded 1e-05, got 0.00001",
                "number written differently at $.whole: recorded 1.0, got 1",
            ]
        );
        assert_eq!(json_diff(r#"{"n":2}"#, r#"{"n":3}"#), ["value at $.n: recorded 2, got 3"]);
        assert_eq!(
            json_diff(r#"{"ms":"{{any-int}}","rate":"{{any-float}}"}"#, r#"{"ms":1.5,"rate":2}"#),
            [
                "number written differently at $.ms: recorded a whole number, got 1.5",
                "number written differently at $.rate: recorded a number with a decimal point, got 2",
            ]
        );
    }

    #[test]
    fn keys_values_types_and_lengths_are_each_named() {
        assert_eq!(
            json_diff(
                r#"{"a":1,"gone":"x","list":[1,2,3],"t":"text","id":"{{id:1}}","same":"{{id:1}}"}"#,
                r#"{"a":"1","new":null,"list":[1,5],"t":"other","id":"01MA50XHZ9YZJQMR1GW8ZRYAZQ","same":"01MA50XHKWWTCNX4QV53JWPD7F"}"#
            ),
            [
                "value at $.a: recorded 1, got \"1\"",
                "missing key at $.gone: recorded \"x\", got nothing",
                "length at $.list: recorded 3 items, got 2 items",
                "value at $.list[1]: recorded 2, got 5",
                "value at $.t: recorded \"text\", got \"other\"",
                "value at $.same: recorded \"01MA50XHZ9YZJQMR1GW8ZRYAZQ\", got \"01MA50XHKWWTCNX4QV53JWPD7F\"",
                "unexpected key at $.new: recorded nothing, got null",
            ]
        );
    }

    #[test]
    fn integer_ids_are_numbers_that_are_learned() {
        let mut vars = Vars::default();
        let expected = response(
            200,
            &[],
            ResponseBody::Json(Json::parse(r#"[{"id":"{{int:1}}"},{"id":"{{int:1}}"}]"#).unwrap()),
        );
        assert!(compare(&expected, &answer(200, &[], r#"[{"id":41},{"id":41}]"#), &mut vars).is_empty());
        assert_eq!(vars.get("int:1"), Some("41"));
        let diffs = compare(&expected, &answer(200, &[], r#"[{"id":41},{"id":"41"}]"#), &mut vars);
        assert_eq!(diffs[0].to_string(), "value at $[1].id: recorded a number, got \"41\"");
        let diffs = compare(&expected, &answer(200, &[], r#"[{"id":42},{"id":41.0}]"#), &mut vars);
        assert_eq!(
            diffs.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "value at $[0].id: recorded 41, got 42",
                "number written differently at $[1].id: recorded a whole number, got 41.0"
            ]
        );
    }

    #[test]
    fn a_key_that_holds_a_new_variable_is_matched_against_the_unclaimed_keys() {
        let mut vars = Vars::default();
        let expected = Json::parse(r#"{"by_case":{"{{id:1}}":1,"total":1},"case":"{{id:1}}"}"#).unwrap();
        let expected = response(200, &[], ResponseBody::Json(expected));
        let body =
            r#"{"by_case":{"total":1,"01MA50XHZ9YZJQMR1GW8ZRYAZQ":1},"case":"01MA50XHZ9YZJQMR1GW8ZRYAZQ"}"#;
        assert!(compare(&expected, &answer(200, &[], body), &mut vars).is_empty());
        let body = r#"{"by_case":{"total":1,"other":1},"case":"01MA50XHZ9YZJQMR1GW8ZRYAZQ"}"#;
        let diffs = compare(&expected, &answer(200, &[], body), &mut Vars::default());
        assert_eq!(diffs[0].to_string(), "missing key at $.by_case.{{id:1}}: recorded 1, got nothing");
        assert_eq!(diffs[1].to_string(), "unexpected key at $.by_case.other: recorded nothing, got 1");
    }

    #[test]
    fn status_and_recorded_headers_are_checked_and_new_headers_are_not() {
        let expected = response(
            200,
            &[
                ("content-type", "application/json"),
                ("set-cookie", "a={{str:1}}; Path=/"),
                ("set-cookie", "b={{str:2}}; Path=/"),
            ],
            ResponseBody::None,
        );
        let mut vars = Vars::default();
        let fine = answer(
            200,
            &[
                ("date", "x"),
                ("set-cookie", "b=2; Path=/"),
                ("content-type", "application/json"),
                ("set-cookie", "a=1; Path=/"),
            ],
            "",
        );
        assert!(compare(&expected, &fine, &mut vars).is_empty());
        assert_eq!((vars.get("str:1"), vars.get("str:2")), (Some("1"), Some("2")));

        let off = answer(
            404,
            &[("content-type", "application/json; charset=utf-8"), ("set-cookie", "a=1; Path=/")],
            "x",
        );
        let diffs: Vec<String> =
            compare(&expected, &off, &mut vars).iter().map(ToString::to_string).collect();
        assert_eq!(
            diffs,
            [
                "status at status: recorded 200, got 404",
                "header at header content-type: recorded \"application/json\", got [\"application/json; charset=utf-8\"]",
                "header at header set-cookie: recorded \"b=2; Path=/\", got nothing",
                "body at body: recorded no body, got x",
            ]
        );
        let extra = answer(200, &[("set-cookie", "c=3")], "");
        let diffs = compare(&response(200, &[], ResponseBody::None), &extra, &mut vars);
        assert_eq!(diffs[0].to_string(), "header at header set-cookie: recorded nothing, got \"c=3\"");
    }

    #[test]
    fn an_event_stream_is_compared_event_by_event() {
        let events = vec![
            SseEvent {
                fields: vec![("id".into(), "{{int:1}}".into()), ("event".into(), "run_event".into())],
                data: Some(Json::parse(r#"{"id":"{{int:1}}","type":"job_status"}"#).unwrap()),
            },
            SseEvent {
                fields: vec![("id".into(), "{{int:2}}".into())],
                data: Some(Json::parse(r#"{"id":"{{int:2}}"}"#).unwrap()),
            },
        ];
        let expected = response(200, &[], ResponseBody::Sse(events));
        let stream = ": keep-alive\n\nid: 7\nevent: run_event\ndata: {\"id\":7,\"type\":\"job_status\"}\n\nid: 8\r\ndata: {\"id\":8}\r\n\r\n";
        assert!(compare(&expected, &answer(200, &[], stream), &mut Vars::default()).is_empty());
        let stream = "id: 7\nevent: run_event\ndata: {\"id\":9,\"type\":\"job_status\"}\n\n";
        let diffs: Vec<String> = compare(&expected, &answer(200, &[], stream), &mut Vars::default())
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            diffs,
            [
                "length at events: recorded 2 events, got 1 events",
                "value at events[0].data.id: recorded 7, got 9"
            ]
        );
    }

    #[test]
    fn bytes_are_compared_by_digest_and_bad_json_is_a_body_difference() {
        let expected = response(
            200,
            &[],
            ResponseBody::Bytes {
                sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
                size: 5,
            },
        );
        assert!(compare(&expected, &answer(200, &[], "hello"), &mut Vars::default()).is_empty());
        assert_eq!(compare(&expected, &answer(200, &[], "hellp"), &mut Vars::default()).len(), 1);
        let expected = response(200, &[], ResponseBody::Json(Json::Null));
        let diffs = compare(&expected, &answer(200, &[], "<html>"), &mut Vars::default());
        assert_eq!(diffs[0].to_string(), "body at body: recorded JSON, got \"<html>\"");
    }

    #[test]
    fn long_values_are_cut_in_messages() {
        let long = "x".repeat(1000);
        let diffs = json_diff(r#"{"a":"short"}"#, &format!(r#"{{"a":"{long}"}}"#));
        assert!(diffs[0].len() < 500 && diffs[0].contains("… (1002 bytes)"), "{}", diffs[0]);
    }
}
