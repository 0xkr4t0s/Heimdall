//! Variables: the values of a sitting that are new every time (ids, timestamps, tokens).
//!
//! The recording writes them as `{{kind:n}}`. A replay learns each one from the first answer that
//! carries it, checks that it looks like its kind, sends it back wherever the recording did, and
//! expects the same value wherever the recording shows the same variable again.
//!
//! | In the recording | Stands for |
//! |---|---|
//! | `{{id:n}}` | a ULID |
//! | `{{str:n}}` | any text: a token, a derived id, a cursor |
//! | `{{int:n}}` | a database serial (a JSON number, or digits inside text) |
//! | `{{timez:n}}`, `{{timeo:n}}`, `{{timen:n}}` | an ISO 8601 time ending in `Z`, in an offset, or in neither |
//! | `{{any-int}}`, `{{any-float}}` | a number that measures the run (a latency) |
//! | `{{any-timez}}`, `{{any-timeo}}`, `{{any-timen}}` | a time that depends on the day of the run |
//! | `{{http-date}}` | an HTTP date (a cookie's expiry) |
//! | `{{totp}}` | in a request: the operator's current authenticator code |

use std::collections::BTreeMap;

use regex::Regex;

/// What a variable's value must look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Id,
    Str,
    Int,
    TimeZ,
    TimeOffset,
    TimeNaive,
    AnyInt,
    AnyFloat,
    HttpDate,
    Totp,
}

const TIME: &str = r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,6})?";

impl Kind {
    /// Kinds written `{{kind:n}}`: learned from an answer and reused.
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "id" => Kind::Id,
            "str" => Kind::Str,
            "int" => Kind::Int,
            "timez" => Kind::TimeZ,
            "timeo" => Kind::TimeOffset,
            "timen" => Kind::TimeNaive,
            _ => return None,
        })
    }

    /// Kinds written `{{kind}}`: checked for their shape only.
    fn unnamed(name: &str) -> Option<Self> {
        Some(match name {
            "any-int" => Kind::AnyInt,
            "any-float" => Kind::AnyFloat,
            "any-timez" => Kind::TimeZ,
            "any-timeo" => Kind::TimeOffset,
            "any-timen" => Kind::TimeNaive,
            "http-date" => Kind::HttpDate,
            "totp" => Kind::Totp,
            _ => return None,
        })
    }

    /// The regular expression a value of this kind matches when it sits inside text.
    fn pattern(self) -> String {
        match self {
            Kind::Id => "[0-7][0-9A-HJKMNP-TV-Z]{25}".into(),
            Kind::Str => ".+?".into(),
            Kind::Int | Kind::AnyInt => "-?[0-9]+".into(),
            Kind::AnyFloat => r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?".into(),
            Kind::TimeZ => format!("{TIME}Z"),
            Kind::TimeOffset => format!("{TIME}[+-][0-9]{{2}}:[0-9]{{2}}"),
            Kind::TimeNaive => TIME.into(),
            Kind::HttpDate => {
                "[A-Z][a-z]{2}, [0-9]{2} [A-Z][a-z]{2} [0-9]{4} [0-9]{2}:[0-9]{2}:[0-9]{2} GMT".into()
            }
            Kind::Totp => "[0-9]{6}".into(),
        }
    }
}

/// One piece of a recorded text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    Literal(&'a str),
    /// `name` is the whole `kind:n` for a variable that is learned and reused, None for a
    /// placeholder that is only checked for its shape. `raw` is the placeholder as written.
    Var {
        kind: Kind,
        name: Option<&'a str>,
        raw: &'a str,
    },
}

/// Splits a recorded text into literals and placeholders. Braces that are not a placeholder this
/// harness knows stay literal text.
pub(crate) fn tokens(template: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut literal_from = 0;
    let mut at = 0;
    while let Some(open) = template[at..].find("{{") {
        let start = at + open;
        let Some(close) = template[start..].find("}}") else { break };
        let end = start + close + 2;
        let inner = &template[start + 2..start + close];
        let found = match inner.split_once(':') {
            Some((kind, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                Kind::named(kind).map(|kind| (kind, Some(inner)))
            }
            Some(_) => None,
            None => Kind::unnamed(inner).map(|kind| (kind, None)),
        };
        match found {
            Some((kind, name)) => {
                if start > literal_from {
                    out.push(Token::Literal(&template[literal_from..start]));
                }
                out.push(Token::Var { kind, name, raw: &template[start..end] });
                at = end;
                literal_from = end;
            }
            None => at = start + 2,
        }
    }
    if literal_from < template.len() {
        out.push(Token::Literal(&template[literal_from..]));
    }
    out
}

/// A recorded text does not match the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextMismatch {
    /// The recorded text with the variables known so far filled in.
    pub expected: String,
}

/// The variables learned so far, by `kind:n`.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    values: BTreeMap<String, String>,
}

impl Vars {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub(crate) fn set(&mut self, name: &str, value: &str) {
        self.values.insert(name.to_owned(), value.to_owned());
    }

    /// The text to send: every variable replaced by its value. `Err` lists the variables no answer
    /// has given yet.
    pub(crate) fn fill(&self, template: &str) -> Result<String, Vec<String>> {
        let mut out = String::with_capacity(template.len());
        let mut missing = Vec::new();
        for token in tokens(template) {
            match token {
                Token::Literal(text) => out.push_str(text),
                Token::Var { name: Some(name), .. } => match self.get(name) {
                    Some(value) => out.push_str(value),
                    None => missing.push(format!("{{{{{name}}}}}")),
                },
                Token::Var { name: None, raw, .. } => missing.push(raw.to_owned()),
            }
        }
        if missing.is_empty() { Ok(out) } else { Err(missing) }
    }

    /// The recorded text with known variables filled in and the others left as written, for messages.
    pub(crate) fn describe(&self, template: &str) -> String {
        let mut out = String::new();
        for token in tokens(template) {
            match token {
                Token::Literal(text) => out.push_str(text),
                Token::Var { name, raw, .. } => out.push_str(name.and_then(|n| self.get(n)).unwrap_or(raw)),
            }
        }
        out
    }

    /// Checks an answer's text against the recorded text and learns the variables it shows for the
    /// first time.
    pub(crate) fn match_text(&mut self, template: &str, actual: &str) -> Result<(), TextMismatch> {
        let parts = tokens(template);
        if parts.iter().all(|t| matches!(t, Token::Literal(_))) {
            return if template == actual {
                Ok(())
            } else {
                Err(TextMismatch { expected: template.to_owned() })
            };
        }
        let mismatch = |vars: &Self| TextMismatch { expected: vars.describe(template) };
        // (?s): a `str` variable may span lines.
        let mut pattern = String::from(r"(?s)\A");
        let mut groups: Vec<&str> = Vec::new();
        for token in &parts {
            match token {
                Token::Literal(text) => pattern.push_str(&regex::escape(text)),
                Token::Var { kind, name: Some(name), .. } => match self.get(name) {
                    Some(value) => pattern.push_str(&regex::escape(value)),
                    None => {
                        pattern.push_str(&format!("({})", kind.pattern()));
                        groups.push(name);
                    }
                },
                Token::Var { kind, name: None, .. } => pattern.push_str(&format!("(?:{})", kind.pattern())),
            }
        }
        pattern.push_str(r"\z");
        let Ok(regex) = Regex::new(&pattern) else { return Err(mismatch(self)) };
        let Some(found) = regex.captures(actual) else { return Err(mismatch(self)) };
        let mut learned: Vec<(&str, &str)> = Vec::new();
        for (i, name) in groups.iter().enumerate() {
            let value = found.get(i + 1).map_or("", |m| m.as_str());
            match learned.iter().find(|(n, _)| n == name) {
                Some((_, first)) if *first != value => return Err(mismatch(self)), // one variable, two values
                Some(_) => {}
                None => learned.push((name, value)),
            }
        }
        for (name, value) in learned {
            self.set(name, value);
        }
        Ok(())
    }
}

/// `application/x-www-form-urlencoded` pairs, as Python's `urlencode` writes them.
pub(crate) fn urlencode(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (i, (key, value)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        quote_plus(&mut out, key);
        out.push('=');
        quote_plus(&mut out, value);
    }
    out
}

fn quote_plus(out: &mut String, text: &str) {
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "01MA50XHZ9YZJQMR1GW8ZRYAZQ";
    const ID_B: &str = "01MA50XHKWWTCNX4QV53JWPD7F";

    #[test]
    fn a_variable_is_learned_once_and_must_stay_the_same() {
        let mut vars = Vars::default();
        vars.match_text("{{id:4}}", ID_A).unwrap();
        assert_eq!(vars.get("id:4"), Some(ID_A));
        vars.match_text("/api/cases/{{id:4}}/jobs", &format!("/api/cases/{ID_A}/jobs")).unwrap();
        let err = vars.match_text("{{id:4}}", ID_B).unwrap_err();
        assert_eq!(err.expected, ID_A);
        assert_eq!(vars.fill("/api/cases/{{id:4}}").unwrap(), format!("/api/cases/{ID_A}"));
        assert_eq!(vars.fill("{{id:4}}/{{id:5}}").unwrap_err(), ["{{id:5}}"]);
    }

    #[test]
    fn a_value_must_look_like_its_kind() {
        let mut vars = Vars::default();
        assert!(vars.match_text("{{id:1}}", "not-an-id").is_err());
        assert!(vars.match_text("{{id:1}}", &ID_A.to_lowercase()).is_err());
        assert!(vars.match_text("{{timez:2}}", "2026-12-18T16:49:14.219531+00:00").is_err());
        vars.match_text("{{timez:2}}", "2026-12-18T16:49:14.219531Z").unwrap();
        vars.match_text("{{timez:3}}", "2026-12-18T16:49:14Z").unwrap();
        vars.match_text("{{timeo:4}}", "2026-12-18T16:49:14.2+00:00").unwrap();
        vars.match_text("{{timen:5}}", "2026-12-18T16:49:14").unwrap();
        assert!(vars.match_text("{{timen:6}}", "2026-12-18T16:49:14Z").is_err());
        assert!(vars.match_text("{{int:7}}", "12a").is_err());
        vars.match_text("{{int:7}}", "12").unwrap();
        assert!(vars.match_text("{{str:8}}", "").is_err());
        assert!(!vars.is_empty() && vars.len() == 5);
    }

    #[test]
    fn variables_are_found_inside_cookies_and_other_text() {
        let mut vars = Vars::default();
        vars.match_text(
            "heimdall_session={{str:3}}; HttpOnly; Max-Age=43200; Path=/; SameSite=strict",
            "heimdall_session=tok-en_1; HttpOnly; Max-Age=43200; Path=/; SameSite=strict",
        )
        .unwrap();
        assert_eq!(vars.get("str:3"), Some("tok-en_1"));
        vars.match_text(
            "heimdall_csrf=\"\"; expires={{http-date}}; Max-Age=0",
            "heimdall_csrf=\"\"; expires=Fri, 18 Dec 2026 16:52:52 GMT; Max-Age=0",
        )
        .unwrap();
        assert!(vars.match_text("x={{str:3}}; Secure", "x=tok-en_1").is_err());
        // The same new variable twice in one text must be one value.
        assert!(vars.match_text("{{id:9}} and {{id:9}}", &format!("{ID_A} and {ID_B}")).is_err());
        vars.match_text("{{id:9}} and {{id:9}}", &format!("{ID_A} and {ID_A}")).unwrap();
    }

    #[test]
    fn text_with_braces_that_is_no_placeholder_stays_literal() {
        let mut vars = Vars::default();
        for literal in
            ["{{nope}}", "{{id}}", "{{id:x}}", "{{ id:1 }}", "a {{ b", "{{any-int:3}}", "{{totp:1}}"]
        {
            assert_eq!(tokens(literal), [Token::Literal(literal)], "{literal}");
            vars.match_text(literal, literal).unwrap();
        }
        assert_eq!(
            tokens("a{{id:1}}b{{any-int}}"),
            [
                Token::Literal("a"),
                Token::Var { kind: Kind::Id, name: Some("id:1"), raw: "{{id:1}}" },
                Token::Literal("b"),
                Token::Var { kind: Kind::AnyInt, name: None, raw: "{{any-int}}" }
            ]
        );
    }

    #[test]
    fn a_message_shows_what_is_known_and_leaves_the_rest_as_recorded() {
        let mut vars = Vars::default();
        vars.set("id:1", ID_A);
        assert_eq!(
            vars.describe("x {{id:1}} y {{id:2}} z {{any-int}}"),
            format!("x {ID_A} y {{{{id:2}}}} z {{{{any-int}}}}")
        );
    }

    #[test]
    fn query_pairs_are_encoded_as_python_does() {
        let pairs = vec![
            ("q".to_owned(), "\"berth 7\" -tug".to_owned()),
            ("cursor".to_owned(), "WzEsICJ2b2xuYSJd=".to_owned()),
            ("n".to_owned(), "é~_.".to_owned()),
        ];
        assert_eq!(urlencode(&pairs), "q=%22berth+7%22+-tug&cursor=WzEsICJ2b2xuYSJd%3D&n=%C3%A9~_.");
    }
}
