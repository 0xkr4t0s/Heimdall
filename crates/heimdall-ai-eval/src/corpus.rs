//! The eval corpus (08 §6): short documents and, in `expected.jsonl`, what each one states. Port of
//! `heimdall/ai_eval/corpus.py`.
//!
//! One line per document:
//!
//! ```text
//! {"doc": "03_news_fraud_trial.txt",
//!  "entities": [{"id": "p1", "schema": "Person", "names": ["Pieter Van Aelst"]}, ...],
//!  "relations": [{"schema": "Family", "from": "p1", "to": "p2"}, ...]}
//! ```
//!
//! - `origin`, `source_url` and `original_name` are what the evidence item would carry (default: an
//!   upload with neither); with the file's type they give the prompt's `{{source}}` through
//!   `ai_extract`'s own `describe_source`, so the eval sends what production sends.
//! - An entity's `schema` is one schema or a list of acceptable ones; the first is the one recall is
//!   counted under. `names` are the identifying values the document gives for it, the first exactly
//!   as the text has it. A proposed entity matches when one of its identifying values is one of them.
//! - A relation is a relationship entity (`Employment`, `Ownership`, ... from `from` to `to`, see
//!   [`RELATION_ENDS`]) or a link on an entity (`{"schema": "UserAccount", "prop": "owner", ...}`).
//! - `optional: true` marks something a careful reader may or may not take from the text. It isn't
//!   needed for recall, and proposing it isn't a false positive.

use std::path::{Path, PathBuf};

use heimdall_adapter_sdk::pyjson;
use heimdall_adapters::ai_extract::describe_source;
use heimdall_adapters::ai_extract::parse::{SCHEMATA, links_of};
use heimdall_evidence::text::searchable_text;
use sha2::{Digest, Sha256};

pub use crate::expected::{ExpectedDoc, ExpectedEntity, ExpectedRelation, validate_line};
use crate::py::{self, py_repr};

pub const EXPECTED: &str = "expected.jsonl";

/// The corpus in this repository: `backend/tests/ai_eval/corpus/` (it moves with the Python
/// reference's removal, card R26).
pub fn corpus_dir() -> PathBuf {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = crate_dir.parent().and_then(Path::parent).unwrap_or(crate_dir);
    root.join("backend/tests/ai_eval/corpus")
}

/// The document types the corpus holds, by file extension.
pub fn mime_of(name: &str) -> Option<&'static str> {
    match suffix(name) {
        ".txt" => Some("text/plain"),
        ".html" => Some("text/html"),
        ".vtt" => Some("text/vtt"),
        _ => None,
    }
}

/// `PurePath(name).suffix`.
fn suffix(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rfind('.') {
        Some(at) if at > 0 && at + 1 < base.len() => &base[at..],
        _ => "",
    }
}

/// Relationship schemata and the link properties at their two ends, (from, to): the person or owner
/// side first. These aren't counted as entities, only as relations.
pub const RELATION_ENDS: [(&str, (&str, &str)); 7] = [
    ("Ownership", ("owner", "asset")),
    ("Employment", ("employee", "employer")),
    ("Membership", ("member", "organization")),
    ("Directorship", ("director", "organization")),
    ("Family", ("person", "relative")),
    ("Associate", ("person", "associate")),
    ("UnknownLink", ("subject", "object")),
];

/// The two ends of a relationship schema.
pub fn relation_ends(schema: &str) -> Option<(&'static str, &'static str)> {
    RELATION_ENDS.iter().find(|(s, _)| *s == schema).map(|(_, ends)| *ends)
}

/// Relations whose direction the text rarely settles: either way round matches.
pub const UNDIRECTED: [&str; 3] = ["Family", "Associate", "UnknownLink"];

/// Straight and curly quotes, and what a name tends to pick up at its ends.
const EDGES: &str = " .,;:'\"()@\u{201c}\u{201d}\u{2018}\u{2019}";

/// Why the corpus can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CorpusError {
    /// `CorpusError`: the corpus itself is wrong.
    #[error("{0}")]
    Invalid(String),
    /// What Python lets escape while reading it (an `OSError` or `UnicodeDecodeError`): the
    /// command fails with a traceback there.
    #[error("{0}")]
    Unreadable(String),
}

/// A document with its expectations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub expected: ExpectedDoc,
    /// What `ai_extract` would read: `searchable_text` of the file.
    pub text: String,
}

impl Document {
    pub fn name(&self) -> &str {
        &self.expected.doc
    }

    /// The prompt's `{{source}}`, exactly as `ai_extract` would describe this evidence. Panics,
    /// like the reference's `KeyError`, for a name without a corpus type (a loaded corpus has none).
    pub fn source(&self) -> String {
        let e = &self.expected;
        let mime = mime_of(&e.doc).unwrap_or_else(|| panic!("KeyError: {}", py_repr(suffix(&e.doc))));
        describe_source(mime, &e.origin, e.source_url.as_deref(), e.original_name.as_deref())
    }
}

fn read(path: &Path) -> Result<Vec<u8>, CorpusError> {
    std::fs::read(path).map_err(|e| CorpusError::Unreadable(py::os_error(&e, path)))
}

/// SHA-256 over expected.jsonl and every document it lists, so a baseline is only compared with
/// runs on the same corpus. Call it on a corpus [`load`] accepted.
pub fn fingerprint(directory: &Path) -> Result<String, CorpusError> {
    let expected = read(&directory.join(EXPECTED))?;
    let mut h = Sha256::new();
    h.update(&expected);
    let text = py::decode_utf8(&expected).map_err(CorpusError::Unreadable)?;
    for line in py::splitlines(text) {
        if !py::py_strip(line).is_empty() {
            let name = pyjson::loads_str(line)
                .ok()
                .and_then(|v| v.get("doc").and_then(|d| d.as_str().map(str::to_owned)))
                .ok_or_else(|| CorpusError::Unreadable(format!("{EXPECTED}: a line without a doc")))?;
            h.update(b"\0");
            h.update(name.as_bytes());
            h.update(b"\0");
            h.update(read(&directory.join(&name))?);
        }
    }
    Ok(hex::encode(h.finalize()))
}

/// How identifying values are compared: case-folded, whitespace collapsed, and without the
/// punctuation a name tends to pick up at its ends (`@handle`, `Inc.`, quotes).
pub fn fold(value: &str) -> String {
    let squashed: Vec<&str> = py::split(value).collect();
    py::casefold(&squashed.join(" ")).trim_matches(|c| EDGES.contains(c)).to_owned()
}

/// Every document with its expectations, checked: see [`check`].
pub fn load(directory: &Path) -> Result<Vec<Document>, CorpusError> {
    let path = directory.join(EXPECTED);
    if !path.is_file() {
        return Err(CorpusError::Invalid(format!("no {EXPECTED} in {}", py::path_str(directory))));
    }
    let bytes = read(&path)?;
    let content = py::decode_utf8(&bytes).map_err(CorpusError::Unreadable)?;
    let mut docs: Vec<Document> = Vec::new();
    for (index, line) in py::splitlines(content).into_iter().enumerate() {
        let number = index + 1;
        if py::py_strip(line).is_empty() {
            continue;
        }
        let expected = validate_line(line)
            .map_err(|e| CorpusError::Invalid(format!("{EXPECTED} line {number}: {e}")))?;
        let file = directory.join(&expected.doc);
        let mime = mime_of(&expected.doc);
        let Some(mime) = mime.filter(|_| file.is_file()) else {
            return Err(CorpusError::Invalid(format!(
                "{}: missing, or not one of .txt, .html, .vtt",
                expected.doc
            )));
        };
        let Some(text) = searchable_text(mime, &read(&file)?) else {
            return Err(CorpusError::Invalid(format!("{}: no text", expected.doc)));
        };
        docs.push(Document { expected, text });
    }
    let mut seen = std::collections::HashSet::new();
    if !docs.iter().all(|d| seen.insert(d.name().to_owned())) {
        return Err(CorpusError::Invalid(format!("{EXPECTED} lists a document twice")));
    }
    for doc in &docs {
        check(doc)?;
    }
    Ok(docs)
}

fn is_schema(name: &str) -> bool {
    SCHEMATA.iter().any(|(s, _)| *s == name)
}

/// Expectations that can't be scored fairly are errors: unknown schemata or link props, ids that
/// are used twice or never defined, and a first name the text doesn't contain.
pub fn check(doc: &Document) -> Result<(), CorpusError> {
    let fail = |message: String| Err(CorpusError::Invalid(format!("{}: {message}", doc.name())));
    let mut ids: Vec<&ExpectedEntity> = Vec::new();
    let folded = fold(&doc.text);
    for ent in &doc.expected.entities {
        if ids.iter().any(|e| e.id == ent.id) {
            return fail(format!("id {} defined twice", ent.id));
        }
        ids.push(ent);
        for schema in &ent.schemata {
            if !is_schema(schema) || relation_ends(schema).is_some() {
                return fail(format!(
                    "{} has schema {}, which isn't an entity type",
                    ent.id,
                    py_repr(schema)
                ));
            }
        }
        if !folded.contains(&fold(&ent.names[0])) {
            return fail(format!("{}'s first name {} is not in the text", ent.id, py_repr(&ent.names[0])));
        }
    }
    for rel in &doc.expected.relations {
        for end in [&rel.from, &rel.to] {
            let Some(target) = ids.iter().rev().find(|e| e.id == *end) else {
                return fail(format!("relation to undefined id {end}"));
            };
            if target.optional && !rel.optional {
                return fail(format!("a required relation can't end at optional {end}"));
            }
        }
        for schema in &rel.schemata {
            match &rel.prop {
                None if relation_ends(schema).is_none() => {
                    return fail(format!("{} is not a relationship schema (give a prop?)", py_repr(schema)));
                }
                Some(prop) if !links_of(schema).is_some_and(|links| links.contains(&prop.as_str())) => {
                    return fail(format!("{schema} has no link {}", py_repr(prop)));
                }
                _ => {}
            }
        }
    }
    Ok(())
}
