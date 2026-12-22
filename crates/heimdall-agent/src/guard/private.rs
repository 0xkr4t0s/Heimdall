//! What is private in a case, and finding it in the input of a tool call (AI-013).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use heimdall_geoint_types::{PrivateKind, PrivateValue, ReleasedValue};
use regex::Regex;
use serde_json::{Map, Value};

use crate::guard::text::{MIN_DIGITS, MIN_WEIGHT, Plain, readings, weight, words};

/// So many words of a note in a row are a passage of it, when they say at least [`PASSAGE_WEIGHT`]: five,
/// and ten for a script whose characters each count as a word.
const PASSAGE: usize = 5;
const PASSAGE_LENGTHS: [usize; 2] = [PASSAGE, 10];
const PASSAGE_WEIGHT: usize = 16;
/// The most values named for one call.
const NAMED: usize = 20;
/// The most of a value that is named.
const SHOWN: usize = 200;
/// The most words of a passage that are named, and so released, as one.
const PIECE: usize = 25;

/// A value the case has on record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub kind: PrivateKind,
    pub value: String,
    /// The name of a person, whose last name alone counts too.
    pub person: bool,
}

#[derive(Debug)]
struct Known {
    kind: PrivateKind,
    shown: String,
    plain: Plain,
}

/// The private values of a case, for the calls of one investigation.
#[derive(Debug, Default)]
pub struct Private {
    known: Vec<Known>,
    /// The passages of the case's own texts, see [`PASSAGE_LENGTHS`].
    passages: BTreeSet<String>,
}

static CONTACT: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"(?x) [\w.+-]+@[\w-]+(?:\.[\w-]+)+ | https?://[^\s<>()\[\]]+ | \b(?:[\w-]+\.)+[a-zA-Z]{2,}\b (?:/[^\s<>()\[\]]*)?").unwrap()
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"\+?\(?\d[\d\s()./-]*\d").unwrap()
});
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(r"\b[A-Z0-9][A-Z0-9-]{4,}[A-Z0-9]\b").unwrap()
});
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(
        r"^\(?(?:(?:19|20)\d\d[-./]\d{1,2}[-./]\d{1,2}|\d{1,2}[-./]\d{1,2}[-./](?:19|20)\d\d)(?:[\sT].*)?$",
    )
    .unwrap()
});

impl Private {
    /// `facts` are the case's values, `texts` what the operator wrote about it: its title, description and
    /// notes. What `asked` names, the operator's words to this very investigation, isn't private in it.
    pub fn new(facts: impl IntoIterator<Item = Fact>, texts: &[String], asked: &[String]) -> Self {
        let mut found = Self::default();
        let asked: Vec<Plain> = asked.iter().map(|t| Plain::new(t)).collect();
        let mut seen = BTreeSet::new();
        let mut add = |kind: PrivateKind, value: &str| {
            let shown = value.trim();
            let plain = Plain::new(if kind == PrivateKind::Contact { bare(shown) } else { shown });
            if plain.weight() < MIN_WEIGHT || asked.iter().any(|a| a.has(&plain)) {
                return;
            }
            if seen.insert(plain.as_words().to_owned()) {
                found.known.push(Known { kind, shown: shown.chars().take(SHOWN).collect(), plain });
            }
        };
        for fact in facts {
            add(fact.kind, &fact.value);
            if fact.person
                && let Some(last) = last_name(&fact.value)
            {
                add(PrivateKind::Name, last);
            }
            if fact.kind == PrivateKind::Address {
                // The street and number without the town, or the other way round.
                let telling = |p: &&str| p.contains(|c: char| c.is_ascii_digit()) && words(p).len() > 1;
                fact.value.split([',', '\n', ';']).filter(telling).for_each(|p| add(fact.kind, p));
            }
        }
        for text in texts {
            CONTACT
                .find_iter(text)
                .for_each(|m| add(PrivateKind::Contact, m.as_str().trim_end_matches(['.', ','])));
            let numbers = NUMBER.find_iter(text).map(|m| m.as_str()).filter(|n| !DATE.is_match(n));
            let long = |n: &&str| n.chars().filter(char::is_ascii_digit).count() >= MIN_DIGITS;
            numbers.filter(long).for_each(|n| add(PrivateKind::Number, n));
            let mixed = |c: &&str| {
                c.contains(|c: char| c.is_ascii_digit()) && c.contains(|c: char| c.is_ascii_uppercase())
            };
            CODE.find_iter(text).map(|m| m.as_str()).filter(mixed).for_each(|c| add(PrivateKind::Number, c));
            names(text).iter().for_each(|n| add(PrivateKind::Name, n));
            // A title of one word, such as "Photo", would hold every other search.
            if (2..PASSAGE).contains(&words(text).len()) {
                add(PrivateKind::Note, text);
            }
        }
        for text in texts {
            found.passages.extend(passages(&words(text)).map(|(_, _, p)| p));
        }
        found.passages.retain(|p| !asked.iter().any(|a| a.has_words(p)));
        // The longest first, so that a whole name is named and not each of its parts.
        found.known.sort_by_key(|k| std::cmp::Reverse(k.plain.as_words().chars().count()));
        found
    }

    /// What of the case a call with this input would send, without what the operator released for `tool`.
    pub fn find(
        &self,
        tool: &str,
        input: &Map<String, Value>,
        released: &[ReleasedValue],
    ) -> Vec<PrivateValue> {
        let mut fields = Vec::new();
        for (name, value) in input {
            leaves(name, value, &mut fields);
        }
        // Last, all fields together: a name can be split over two of them.
        let all: Vec<&str> = fields.iter().map(|(_, text)| text.as_str()).collect();
        fields.push((String::new(), all.join(" ")));

        let mut found: Vec<(PrivateValue, Plain)> = Vec::new();
        let mut add = |kind, value: &str, field: &str| {
            let plain = Plain::new(bare(value));
            let named = |(_, longer): &(PrivateValue, Plain)| longer.has_words(plain.as_words());
            if !found.iter().any(named) {
                let value = PrivateValue { kind, value: value.to_owned(), field: field.to_owned() };
                found.push((value, plain));
            }
        };
        for (field, text) in &fields {
            let readings = readings(text);
            for known in self.known.iter().filter(|k| readings.iter().any(|r| r.has(&k.plain))) {
                add(known.kind, &known.shown, field);
            }
            for passage in readings.iter().flat_map(|r| self.passages_in(r)) {
                add(PrivateKind::Note, &passage, field);
            }
        }
        // A released name releases its parts.
        let released: Vec<Plain> =
            released.iter().filter(|r| r.tool == tool).map(|r| Plain::new(bare(&r.value))).collect();
        let kept = |plain: &Plain| !released.iter().any(|r| r.has_words(plain.as_words()));
        found.into_iter().filter(|(_, plain)| kept(plain)).map(|(v, _)| v).take(NAMED).collect()
    }

    /// The stretches of a text that are word for word in the case's own texts. A long one is named in
    /// pieces and never cut: what is named is what a release covers, so a cut one would let its rest go too.
    fn passages_in(&self, text: &Plain) -> Vec<String> {
        let words: Vec<String> = text.as_words().split_whitespace().map(str::to_owned).collect();
        let mut hits: Vec<(usize, usize)> = passages(&words)
            .filter(|(_, _, p)| self.passages.contains(p))
            .map(|(from, to, _)| (from, to))
            .collect();
        hits.sort_unstable();
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (from, to) in hits {
            match out.last_mut() {
                Some((_, end)) if from < *end => *end = to.max(*end),
                _ => out.push((from, to)),
            }
        }
        out.into_iter().flat_map(|(from, to)| words[from..to].chunks(PIECE)).map(|w| w.join(" ")).collect()
    }
}

/// The passages of a text: where each starts and ends, and its words as [`Plain::has_words`] takes them.
fn passages(words: &[String]) -> impl Iterator<Item = (usize, usize, String)> {
    let long = |n: usize| words.windows(n).enumerate().filter(|(_, w)| weight(w) >= PASSAGE_WEIGHT);
    PASSAGE_LENGTHS
        .into_iter()
        .flat_map(move |n| long(n).map(move |(at, w)| (at, at + n, format!(" {} ", w.join(" ")))))
}

/// A web address without the start that it is often written without.
fn bare(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

/// `Doe` of `Jane Doe` and of `Doe, Jane`.
fn last_name(name: &str) -> Option<&str> {
    match name.split_once(',') {
        Some((last, _)) => Some(last.trim()),
        None => name.split_whitespace().last().filter(|last| *last != name.trim()),
    }
}

/// Two words in a row that both begin with a capital: most names in a text, and some more.
fn names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut before: Option<&str> = None;
    for raw in text.split_whitespace() {
        let word = raw.trim_matches(|c: char| !c.is_alphanumeric());
        let opens = !raw.starts_with(|c: char| c.is_alphanumeric());
        let ends = !raw.ends_with(|c: char| c.is_alphanumeric());
        let capital =
            word.starts_with(char::is_uppercase) && word.chars().filter(|c| c.is_alphabetic()).count() > 1;
        if let Some(first) = before.filter(|_| capital && !opens) {
            out.push(format!("{first} {word}"));
        }
        before = (capital && !ends).then_some(word);
    }
    out
}

/// The texts and numbers of an input with the field each is in, and the names of fields that aren't the
/// tool's own, such as a tag's.
fn leaves(at: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::String(text) => out.push((at.to_owned(), text.clone())),
        Value::Number(number) => out.push((at.to_owned(), number.to_string())),
        Value::Array(items) => items.iter().for_each(|v| leaves(at, v, out)),
        Value::Object(fields) => {
            for (name, value) in fields {
                out.push((at.to_owned(), name.clone()));
                leaves(&format!("{at}.{name}"), value, out);
            }
        }
        Value::Null | Value::Bool(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fact(kind: PrivateKind, value: &str) -> Fact {
        Fact { kind, value: value.into(), person: kind == PrivateKind::Name }
    }

    fn found(private: &Private, input: Value) -> Vec<(PrivateKind, String, String)> {
        let found = private.find("web_search", input.as_object().unwrap(), &[]);
        found.into_iter().map(|v| (v.kind, v.value, v.field)).collect()
    }

    fn row(kind: PrivateKind, value: &str, field: &str) -> (PrivateKind, String, String) {
        (kind, value.into(), field.into())
    }

    #[test]
    fn ai013_a_value_of_the_case_is_found_where_it_is() {
        let facts = [
            fact(PrivateKind::Name, "Jane Doering"),
            fact(PrivateKind::Address, "Musterstraße 12, 10115 Berlin"),
            fact(PrivateKind::Contact, "jd@example.org"),
        ];
        let case = Private::new(facts, &[], &[]);
        // The whole name is named once, though its last name is known too.
        let name = |field: &str| vec![row(PrivateKind::Name, "Jane Doering", field)];
        assert_eq!(found(&case, json!({"query": "jane doering berlin"})), name("query"));
        assert_eq!(found(&case, json!({"a": {"b": ["x", "Jane Doering"]}})), name("a.b"));
        assert_eq!(found(&case, json!({"tags": {"Jane Doering": 1}})), name("tags"));
        assert_eq!(found(&case, json!({"first": "Jane", "last": "Doering"}))[0].1, "Doering");
        assert_eq!(found(&case, json!({"q": "Doering family"})), [row(PrivateKind::Name, "Doering", "q")]);
        assert_eq!(
            found(&case, json!({"q": "musterstrasse 12"})),
            [row(PrivateKind::Address, "Musterstraße 12", "q")]
        );
        assert_eq!(
            found(&case, json!({"u": "https://x.test/?m=jd%40example.org"}))[0].0,
            PrivateKind::Contact
        );
        // What is only alike goes out.
        assert_eq!(found(&case, json!({"q": "Berlin main station", "n": 12, "on": true, "none": null})), []);
    }

    #[test]
    fn ai013_a_value_split_over_two_fields_is_found_in_all_of_them() {
        let case = Private::new(
            [Fact { kind: PrivateKind::Name, value: "Blue Harbour".into(), person: false }],
            &[],
            &[],
        );
        assert_eq!(
            found(&case, json!({"a": "Blue", "b": "Harbour"})),
            [row(PrivateKind::Name, "Blue Harbour", "")]
        );
    }

    #[test]
    fn ai013_a_number_is_found_as_text_and_as_a_number() {
        let case = Private::new([fact(PrivateKind::Contact, "+49 170 1234567")], &[], &[]);
        for input in [
            json!({"q": "call 0170/1234567"}),
            json!({"radius": 1701234567_i64}),
            json!({"lat": 1.701234567}),
        ] {
            assert_eq!(found(&case, input.clone()).len(), 1, "{input}");
        }
    }

    #[test]
    fn ai013_notes_are_read_for_names_numbers_and_passages() {
        let note = "Met Jane Doe on 2026-12-01 at the old quay. Her van is B-AB 1234, call +49 30 9876543 or \
                    mail jd@example.org. She keeps the second key under the blue boat behind the shed.";
        let case = Private::new([], &[note.to_owned(), "Harbour case".to_owned(), "Photo".to_owned()], &[]);
        let kinds = |q: &str| found(&case, json!({"q": q})).into_iter().map(|f| f.0).collect::<Vec<_>>();
        assert_eq!(kinds("Jane Doe"), [PrivateKind::Name]);
        assert_eq!(kinds("030 9876543"), [PrivateKind::Number]);
        assert_eq!(kinds("example.org jd@example.org"), [PrivateKind::Contact]);
        assert_eq!(kinds("harbour case"), [PrivateKind::Note]);
        let passage = found(&case, json!({"q": "is there a key under the blue boat behind the shed?"}));
        assert_eq!(passage, [row(PrivateKind::Note, "key under the blue boat behind the shed", "q")]);
        for free in ["2026-12-01", "blue boat", "under the bridge", "an old quay with a crane", "photo"] {
            assert_eq!(kinds(free), [], "{free}");
        }
    }

    #[test]
    fn ai013_a_passage_is_found_encoded_and_released_no_further_than_named() {
        let note: Vec<String> = (0..80).map(|n| format!("word{n}")).collect();
        let case = Private::new([], &[note.join(" ")], &[]);
        let start = note[..30].join("%20");
        for q in [format!("https://x.test/?d={start}"), note[..30].join("+")] {
            assert_eq!(found(&case, json!({"q": q}))[0].1, note[..25].join(" "));
        }
        let find = |words: &[String], released: &[ReleasedValue]| {
            case.find("web_search", json!({"q": words.join(" ")}).as_object().unwrap(), released)
        };
        let release = |v: PrivateValue| ReleasedValue { tool: "web_search".into(), value: v.value };
        let released: Vec<ReleasedValue> = find(&note[..30], &[]).into_iter().map(release).collect();
        assert_eq!(find(&note[..30], &released), []);
        assert_eq!(find(&note, &released)[0].value, note[25..50].join(" "));
    }

    #[test]
    fn ai013_what_the_operator_asked_for_goes_out() {
        let facts = || [fact(PrivateKind::Name, "Hotel Adlon"), fact(PrivateKind::Name, "Jane Doering")];
        let notes =
            ["We think it is the back door of the Hotel Adlon in the winter of that year.".to_owned()];
        let case = Private::new(facts(), &notes, &["Is it near the hotel ADLON?".to_owned()]);
        assert_eq!(found(&case, json!({"q": "Hotel Adlon"})), []);
        assert_eq!(found(&case, json!({"q": "Hotel Adlon Doering"})).len(), 1);
        assert_eq!(found(&case, json!({"q": "back door of the Hotel Adlon"}))[0].0, PrivateKind::Note);
    }

    #[test]
    fn ai013_a_release_holds_for_its_tool_and_value() {
        let case = Private::new(
            [fact(PrivateKind::Name, "Jane Doering"), fact(PrivateKind::Name, "Sam Roe")],
            &[],
            &[],
        );
        let input = json!({"q": "Jane Doering and Sam Roe"});
        let released = [ReleasedValue { tool: "web_search".into(), value: "Jane Doering".into() }];
        let left = |tool: &str| case.find(tool, input.as_object().unwrap(), &released).len();
        assert_eq!((left("web_search"), left("geo_nominatim")), (1, 2));
    }
}
