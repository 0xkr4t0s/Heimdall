//! Shared by the adapters that read a whole case (`ai_summary`, `ai_suggest`; AI-003, AI-004,
//! ADR-0026): port of `adapters/case_kit.py`.
//!
//! The case's findings (`ctx.read_case`) become a briefing: plain text where every statement and
//! note has a short reference (`F12`, `N3`), and, for suggestions, every runnable pivot one too
//! (`P4`). The model cites references; [`cite`] turns them back into the statement, note and
//! evidence item each one stands for, so every claim in the output traces to its source (AI-002).
//! References the briefing doesn't hold are dropped, never guessed.
//!
//! Lengths are counted in characters, as Python counts them, and whitespace is Python's.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::adapter::{AdapterInput, InputError};
use crate::context::{CaseFindings, PivotOption};
use crate::pystr::{self, collapse_space, strip};

/// Characters of one value in the briefing.
pub const MAX_LINE: usize = 300;
/// Characters of a case prompt besides the case file, the brief and the focus.
pub const PROMPT_ROOM: i64 = 8000;
/// Characters of a reference the model gave, as reported back.
pub const MAX_REF: usize = 20;

/// `CaseInput`: an optional focus (at most 500 characters).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseInput {
    pub focus: String,
}

impl AdapterInput for CaseInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of CaseInput",
            )]);
        };
        match object.get("focus") {
            None => Ok(Self::default()),
            Some(Value::String(s)) if pystr::len(s) <= 500 => Ok(Self { focus: s.clone() }),
            Some(Value::String(_)) => {
                Err(vec![InputError::at("focus", "String should have at most 500 characters")])
            }
            Some(_) => Err(vec![InputError::at("focus", "Input should be a valid string")]),
        }
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "focus": {
                    "default": "",
                    "description": "Optional: a question or angle to concentrate on, e.g. who runs the domain",
                    "maxLength": 500,
                    "title": "Focus",
                    "type": "string"
                }
            },
            "title": "CaseInput",
            "type": "object"
        })
    }
}

/// What one cited reference stands for (AI-002): a statement of an entity, with the evidence item it
/// came from when it has one, or a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseCitation {
    /// The briefing reference the model cited (`F12`, `N3`).
    #[serde(rename = "ref")]
    pub reference: String,
    /// The fact as the model read it.
    pub text: String,
    pub entity_id: Option<String>,
    pub caption: Option<String>,
    pub statement_id: Option<i64>,
    pub note_id: Option<String>,
    pub evidence_sha256: Option<String>,
    /// The adapter, `operator`, or `ai` for accepted AI values.
    pub source: Option<String>,
    /// Accepted AI values: the passage of the evidence they cite.
    pub quote: Option<String>,
}

/// The case file, and what its references stand for, in the order they were given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Briefing {
    pub text: String,
    pub facts: Vec<CaseCitation>,
    pub options: Vec<(String, PivotOption)>,
    /// Entities that made it into the text.
    pub entities: usize,
    pub notes: usize,
    /// The case holds more than the briefing shows.
    pub truncated: bool,
}

impl Briefing {
    pub fn empty(&self) -> bool {
        self.facts.is_empty()
    }

    /// The citation a fact reference stands for.
    pub fn fact(&self, reference: &str) -> Option<&CaseCitation> {
        self.facts.iter().find(|c| c.reference == reference)
    }

    /// The pivot an option reference stands for.
    pub fn option(&self, reference: &str) -> Option<&PivotOption> {
        self.options.iter().find(|(r, _)| r == reference).map(|(_, p)| p)
    }

    fn set_fact(&mut self, citation: CaseCitation) {
        match self.facts.iter_mut().find(|c| c.reference == citation.reference) {
            Some(existing) => *existing = citation,
            None => self.facts.push(citation),
        }
    }
}

/// `defuse`: neutralises the case file's delimiter inside data (`<case_file>` becomes
/// `&lt;case_file>`), so captured text can't close the case file early. Matched without regard to
/// case as Python's `re.IGNORECASE` does, which also takes `ſ` for `s` and `ı`/`İ` for `i`.
pub fn defuse(text: &str) -> String {
    static DELIMITER: LazyLock<Regex> = LazyLock::new(|| {
        let s = pystr::SPACE_CLASS;
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new(&format!("<({s}*/?{s}*[cC][aA][sSſ][eE]_[fF][iIİı][lL][eE])")).unwrap()
    });
    DELIMITER.replace_all(text, "&lt;${1}").into_owned()
}

fn clean(value: &str, limit: usize) -> String {
    let one = defuse(strip(&collapse_space(value)));
    if pystr::len(&one) <= limit { one } else { format!("{}…", pystr::prefix(&one, limit - 1)) }
}

fn label(prop: &str) -> String {
    static CAMEL: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::unwrap_used)] // a constant pattern
        Regex::new("([a-z])([A-Z])").unwrap()
    });
    CAMEL.replace_all(prop, "${1} ${2}").to_lowercase()
}

/// `f"{when:%Y-%m-%d}"` as glibc's `strftime` writes it (the year unpadded below 1000).
fn day(when: &OffsetDateTime) -> String {
    format!("{}-{:02}-{:02}", when.year(), u8::from(when.month()), when.day())
}

/// `bool(text)` for an optional string: None and `""` are both false.
fn present(text: Option<&str>) -> Option<&str> {
    text.filter(|t| !t.is_empty())
}

struct Lines {
    lines: Vec<String>,
    size: usize,
}

impl Lines {
    /// Adds the block when it fits in `room` (counting a newline per line), else nothing.
    fn fits(&mut self, block: Vec<String>, room: usize) -> bool {
        let n: usize = block.iter().map(|b| pystr::len(b) + 1).sum();
        if self.size + n > room {
            return false;
        }
        self.lines.extend(block);
        self.size += n;
        true
    }
}

/// `briefing`: the findings as numbered lines, newest entities first, until `max_chars`. An entity
/// is either shown with its statements or left out; notes and options follow the same rule. With
/// options, a quarter of the room is kept for them and the notes, and they come before the notes.
pub fn briefing(findings: &CaseFindings, max_chars: usize, with_options: bool) -> Briefing {
    let mut out = Briefing::default();
    let mut lines = Lines { lines: Vec::new(), size: 0 };
    let mut truncated = findings.entities_total > findings.entities.len() as i64
        || findings.notes_total > findings.notes.len() as i64;
    // Python dicts: a repeated id takes its last position and caption.
    let mut ent_ref: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut caption_of: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for (i, e) in findings.entities.iter().enumerate() {
        ent_ref.insert(e.id.as_str(), format!("E{}", i + 1));
        caption_of.insert(e.id.as_str(), e.caption.as_str());
    }
    let mut facts = 0usize;
    let mut shown: HashSet<&str> = HashSet::new();
    let entity_room = if with_options { max_chars * 3 / 4 } else { max_chars };

    lines.fits(vec!["## Entities".to_owned()], max_chars);
    for e in &findings.entities {
        let caption = clean(&e.caption, MAX_LINE);
        let shown_caption = if caption.is_empty() { "(no name)" } else { caption.as_str() };
        let mut block = vec![format!("{} {}: {shown_caption}", ent_ref[e.id.as_str()], e.entity_schema)];
        let mut cites = Vec::new();
        for st in &e.statements {
            facts += 1;
            let reference = format!("F{facts}");
            let source = if st.origin == "adapter" { st.adapter.clone() } else { Some(st.origin.clone()) };
            let source_text = source.clone().unwrap_or_else(|| "None".to_owned());
            let value = if st.prop_type == "entity" {
                let target = ent_ref.get(st.value.as_str());
                let named_raw = present(st.target_caption.as_deref())
                    .or_else(|| present(caption_of.get(st.value.as_str()).copied()))
                    .unwrap_or(&st.value);
                let named = clean(named_raw, MAX_LINE);
                match target {
                    Some(t) => format!("→ {t} {named}"),
                    None => format!("→ {named}"),
                }
            } else {
                clean(&st.value, MAX_LINE)
            };
            let evidence = present(st.evidence_sha256.as_deref());
            let mut place = source_text.clone();
            if let Some(sha) = evidence {
                place.push_str(&format!(", evidence {}", pystr::prefix(sha, 12)));
            }
            let prop = label(&st.prop);
            block.push(format!("  {reference} {prop}: {value} ({place}, seen {})", day(&st.last_seen)));
            cites.push(CaseCitation {
                reference,
                text: format!("{caption}: {prop} {value}"),
                entity_id: Some(e.id.clone()),
                caption: Some(e.caption.clone()),
                statement_id: Some(st.id),
                note_id: None,
                evidence_sha256: st.evidence_sha256.clone(),
                source,
                quote: st.quote.clone(),
            });
        }
        if e.statements_total > e.statements.len() as i64 {
            block.push(format!(
                "  ({} more values not shown)",
                e.statements_total - e.statements.len() as i64
            ));
            truncated = true;
        }
        if !lines.fits(block, entity_room) {
            truncated = true;
            break;
        }
        for c in cites {
            out.set_fact(c);
        }
        out.entities += 1;
        shown.insert(e.id.as_str());
    }

    let add_notes = |out: &mut Briefing, lines: &mut Lines, truncated: &mut bool| {
        if findings.notes.is_empty()
            || !lines.fits(vec![String::new(), "## Operator's notes".to_owned()], max_chars)
        {
            return;
        }
        for (i, n) in findings.notes.iter().enumerate() {
            let reference = format!("N{}", i + 1);
            let about = match n.entity_id.as_deref().and_then(|id| ent_ref.get(id)) {
                Some(r) => format!(", about {r}"),
                None => String::new(),
            };
            let mut text = defuse(strip(&collapse_space(&n.text)));
            if n.truncated {
                text.push_str(" …");
            }
            if !lines.fits(vec![format!("{reference} ({}{about}): {text}", day(&n.updated_at))], max_chars) {
                *truncated = true;
                break;
            }
            out.set_fact(CaseCitation {
                reference,
                text: clean(&n.text, MAX_LINE),
                entity_id: n.entity_id.clone(),
                caption: caption_of.get(n.entity_id.as_deref().unwrap_or("")).map(|c| (*c).to_owned()),
                statement_id: None,
                note_id: Some(n.id.clone()),
                evidence_sha256: None,
                source: Some("operator".to_owned()),
                quote: None,
            });
            out.notes += 1;
            *truncated = *truncated || n.truncated;
        }
    };

    let add_options = |out: &mut Briefing, lines: &mut Lines, truncated: &mut bool| {
        if !with_options
            || findings.pivots.is_empty()
            || !lines.fits(vec![String::new(), "## Tools that can run next".to_owned()], max_chars)
        {
            return;
        }
        for p in &findings.pivots {
            if !shown.contains(p.entity_id.as_str()) {
                continue; // its entity didn't fit
            }
            let reference = format!("P{}", out.options.len() + 1);
            let entity = &ent_ref[p.entity_id.as_str()];
            let value = if is_sha256(&p.value) {
                format!("{}…", &p.value[..12])
            } else {
                clean(&p.value, MAX_LINE)
            };
            let noisy = if p.noisy { " (noisy: visible to third parties)" } else { "" };
            if !lines.fits(
                vec![format!("{reference} {} on {} {value} (from {entity}){noisy}", p.title, p.kind)],
                max_chars,
            ) {
                *truncated = true;
                break;
            }
            out.options.push((reference, p.clone()));
        }
    };

    // Suggestions need their runs on offer more than old notes: the runs go first.
    if with_options {
        add_options(&mut out, &mut lines, &mut truncated);
    }
    add_notes(&mut out, &mut lines, &mut truncated);
    out.text = lines.lines.join("\n");
    out.truncated = truncated;
    out
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `F` a fact, `N` a note, `P` a run on offer; `G` and `S` are the confirmed locations and files of a
/// report's case file (`heimdall-report`).
fn is_fact_ref(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('F' | 'N' | 'P' | 'G' | 'S')) && {
        let rest = chars.as_str();
        // `$` in Python also matches before one final newline.
        let rest = rest.strip_suffix('\n').unwrap_or(rest);
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }
}

/// `cite`: the citations for the references the model gave, in its order without repeats, and (at
/// most 10 of) the references the briefing doesn't hold, each cut to [`MAX_REF`] characters.
pub fn cite(b: &Briefing, refs: &[String]) -> (Vec<CaseCitation>, Vec<String>) {
    let mut found = Vec::new();
    let mut unknown = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in refs {
        let reference = pystr::strip_chars(strip(raw), "[]").to_uppercase();
        if !seen.insert(reference.clone()) {
            continue;
        }
        match b.fact(&reference) {
            Some(c) if is_fact_ref(&reference) => found.push(c.clone()),
            _ => unknown.push(pystr::prefix(raw, MAX_REF).to_owned()),
        }
    }
    unknown.truncate(10);
    (found, unknown)
}

/// The prompt variables every case prompt takes besides the briefing: `title`, `brief`, `focus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseContext {
    pub title: String,
    pub brief: String,
    pub focus: String,
}

/// `context`.
pub fn context(findings: &CaseFindings, focus: &str) -> CaseContext {
    let brief = defuse(strip(&findings.brief));
    let focus = defuse(strip(focus));
    CaseContext {
        title: clean(&findings.title, 300),
        brief: if brief.is_empty() { "(none)".to_owned() } else { brief },
        focus: if focus.is_empty() { "(none: cover the case as a whole)".to_owned() } else { focus },
    }
}

/// `room`: the case file's size, `max_chars`, or less when the case's model takes less (a local
/// model's context, ADR-0026), after the prompt's own text, the brief and the focus.
pub fn room(max_chars: i64, input_chars: Option<i64>, findings: &CaseFindings, focus: &str) -> i64 {
    let Some(input_chars) = input_chars else {
        return max_chars;
    };
    let rest =
        PROMPT_ROOM + (pystr::len(&findings.title) + pystr::len(&findings.brief) + pystr::len(focus)) as i64;
    0.max(max_chars.min(input_chars - rest))
}

/// `short`: a model string as quoted in `dropped` and the logs: one line, at most `limit`
/// characters, in double quotes.
pub fn short(text: &str, limit: usize) -> String {
    let collapsed = collapse_space(text);
    let one = strip(&collapsed);
    if pystr::len(one) > limit {
        format!("\"{}…\"", pystr::prefix(one, limit))
    } else {
        format!("\"{one}\"")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delimiter_is_defused_in_any_case() {
        assert_eq!(defuse("a </ CASE_FILE> b"), "a &lt;/ CASE_FILE> b");
        assert_eq!(defuse("<caſe_fıle>"), "&lt;caſe_fıle>");
        assert_eq!(defuse("<case-file>"), "<case-file>");
    }

    #[test]
    fn labels_split_camel_case() {
        assert_eq!(label("registrationNumber"), "registration number");
        assert_eq!(label("aBcD"), "a bc d");
    }

    #[test]
    fn short_quotes_one_line() {
        assert_eq!(short("a\n b", 60), "\"a b\"");
        assert_eq!(short("abcdef", 3), "\"abc…\"");
    }
}
