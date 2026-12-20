//! Scoring (08 §6): entity and relation precision and recall, citation validity, and the merge
//! gate. Port of `heimdall/ai_eval/score.py`.
//!
//! Entities and relations are scored on what `ai_extract` would propose: the model's answer after
//! `parse::plan`, which drops values whose quote isn't in the text. Citation validity is scored on
//! the model's raw answer, so it shows how often the model cites badly, before the adapter cleans up.
//!
//! A proposed entity matches an expected one when one of its schemata fits and one of its
//! identifying values ([`IDENT_PROPS`]) is one of the expected names (compared with
//! [`crate::corpus::fold`]). Each expected entity is matched once; a second proposal for the same thing is
//! a false positive. Proposals that match an `optional` expectation don't count either way.
//! Relations are compared on their schema and the expected entities at both ends.

use std::collections::{BTreeSet, HashMap, HashSet};

use heimdall_adapters::ai_extract::parse::{Extraction, MAX_QUOTE, Planned, locate_in, plan, supports};

use crate::corpus::{Document, ExpectedEntity, ExpectedRelation, UNDIRECTED, fold, relation_ends};
use crate::py::{py_repr, py_strip};

pub const IDENT_PROPS: [&str; 11] = [
    "name",
    "alias",
    "username",
    "email",
    "ipAddress",
    "full",
    "street",
    "city",
    "imoNumber",
    "mmsi",
    "registrationNumber",
];

/// The gate (08 §6): what a prompt or model change has to reach before it merges.
pub const THRESHOLDS: [(&str, f64); 2] = [("entity.precision", 0.85), ("citation.validity", 0.95)];
/// On any metric, against the stored baseline.
pub const MAX_DROP: f64 = 0.05;
/// Per-schema metrics are compared with the baseline only with this many items behind them.
pub const MIN_SUPPORT: i64 = 5;
pub const OVERALL: [&str; 5] =
    ["entity.precision", "entity.recall", "relation.precision", "relation.recall", "citation.validity"];

/// Precision is counted under the proposed schema (`tp`, `fp`), recall under the expected one's
/// first schema (`found`, `fn`): a company proposed as an Organization is a hit for Organization's
/// precision and for Company's recall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub tp: i64,
    pub fp: i64,
    pub found: i64,
    pub fn_: i64,
}

impl Counts {
    pub fn add(&mut self, other: &Counts) {
        self.tp += other.tp;
        self.fp += other.fp;
        self.found += other.found;
        self.fn_ += other.fn_;
    }
}

/// A dict of counts by schema, in the order the schemata were first counted.
pub type Table = Vec<(String, Counts)>;

/// `table.setdefault(schema, Counts())`.
pub fn bucket<'a>(table: &'a mut Table, schema: &str) -> &'a mut Counts {
    let at = match table.iter().position(|(s, _)| s == schema) {
        Some(at) => at,
        None => {
            table.push((schema.to_owned(), Counts::default()));
            table.len() - 1
        }
    };
    &mut table[at].1
}

/// One table's counts for a schema, if it has any.
pub fn counts<'a>(table: &'a Table, schema: &str) -> Option<&'a Counts> {
    table.iter().find(|(s, _)| s == schema).map(|(_, c)| c)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocScore {
    pub doc: String,
    /// By schema.
    pub entities: Table,
    pub relations: Table,
    pub citations_valid: i64,
    pub citations_total: i64,
    /// Expected, not proposed.
    pub missed: Vec<String>,
    /// Proposed, not expected.
    pub spurious: Vec<String>,
    pub bad_citations: Vec<String>,
    /// The model couldn't be asked; everything expected counts as missed.
    pub error: Option<String>,
}

/// One chunk's answer: (offset, chunk text, extraction).
pub type Answer = (usize, String, Extraction);

fn chars_prefix(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

// ---- citations ----

/// Every value's quote must be in the text and state the value (`parse::supports`); every link's
/// quote must be in the text.
pub fn check_citations(extractions: &[Answer], score: &mut DocScore) {
    for (_, text, extraction) in extractions {
        let text: Vec<char> = text.chars().collect();
        for ent in &extraction.entities {
            for v in &ent.properties {
                score.citations_total += 1;
                let span =
                    if v.quote.chars().count() <= MAX_QUOTE { locate_in(&text, &v.quote) } else { None };
                let passage: Option<String> = span.map(|(a, b)| text[a..b].iter().collect());
                if passage.as_deref().is_some_and(|p| supports(&v.prop, py_strip(&v.value), p)) {
                    score.citations_valid += 1;
                } else {
                    let why = if span.is_none() { "not in the text" } else { "doesn't state it" };
                    score.bad_citations.push(format!(
                        "{}.{} {}: quote {why}",
                        ent.kind,
                        v.prop,
                        py_repr(&chars_prefix(&v.value, 60))
                    ));
                }
            }
            for link in &ent.links {
                score.citations_total += 1;
                if link.quote.chars().count() <= MAX_QUOTE && locate_in(&text, &link.quote).is_some() {
                    score.citations_valid += 1;
                } else {
                    score.bad_citations.push(format!("{}.{}: quote not in the text", ent.kind, link.prop));
                }
            }
        }
    }
}

// ---- entities ----

fn idents(p: &Planned) -> HashSet<String> {
    let mut out: HashSet<String> =
        IDENT_PROPS.iter().filter_map(|prop| p.props.get(prop)).flatten().map(|v| fold(v)).collect();
    out.remove("");
    out
}

fn caption(p: &Planned) -> String {
    let value = IDENT_PROPS
        .iter()
        .find_map(|k| p.props.get(k).and_then(|values| values.first()))
        .map_or("?", String::as_str);
    format!("{} {}", p.schema, py_repr(value))
}

/// Index of the candidate to match: an unmatched required one, else an optional one, else one
/// already matched (a duplicate).
fn pick(optional: &[bool], matched: &[bool]) -> Option<usize> {
    (0..optional.len()).min_by_key(|&i| {
        if !optional[i] && !matched[i] {
            0
        } else if optional[i] {
            1
        } else {
            2
        }
    })
}

/// Score the proposed entities; map each proposal's ref to the expected id it matched.
fn match_entities(
    planned: &[Planned],
    expected: &[ExpectedEntity],
    score: &mut DocScore,
) -> HashMap<String, String> {
    let names: Vec<HashSet<String>> =
        expected.iter().map(|e| e.names.iter().map(|n| fold(n)).collect()).collect();
    let mut matched: HashSet<String> = HashSet::new();
    let mut mapping: HashMap<String, String> = HashMap::new();
    for p in planned {
        if relation_ends(&p.schema).is_some() {
            continue;
        }
        let keys = idents(p);
        let cands: Vec<&ExpectedEntity> = expected
            .iter()
            .zip(&names)
            .filter(|(e, ns)| e.schemata.contains(&p.schema) && !keys.is_disjoint(ns))
            .map(|(e, _)| e)
            .collect();
        let optional: Vec<bool> = cands.iter().map(|e| e.optional).collect();
        let already: Vec<bool> = cands.iter().map(|e| matched.contains(&e.id)).collect();
        let Some(at) = pick(&optional, &already) else {
            bucket(&mut score.entities, &p.schema).fp += 1;
            score.spurious.push(caption(p));
            continue;
        };
        let hit = cands[at];
        mapping.insert(p.reference.clone(), hit.id.clone());
        if hit.optional {
            matched.insert(hit.id.clone());
        } else if matched.contains(&hit.id) {
            bucket(&mut score.entities, &p.schema).fp += 1;
            score.spurious.push(format!("{} (a second entity for {})", caption(p), py_repr(&hit.names[0])));
        } else {
            bucket(&mut score.entities, &p.schema).tp += 1;
            bucket(&mut score.entities, &hit.schemata[0]).found += 1;
            matched.insert(hit.id.clone());
        }
    }
    for e in expected {
        if !e.optional && !matched.contains(&e.id) {
            bucket(&mut score.entities, &e.schemata[0]).fn_ += 1;
            score.missed.push(format!("{} {}", e.schemata[0], py_repr(&e.names[0])));
        }
    }
    mapping
}

// ---- relations ----

/// schema, prop (for a link on an entity), from id, to id.
pub type Key = (String, Option<String>, String, String);

fn canonical(schema: &str, prop: Option<&str>, a: &str, b: &str) -> Key {
    let (a, b) = if UNDIRECTED.contains(&schema) && b < a { (b, a) } else { (a, b) };
    (schema.to_owned(), prop.map(str::to_owned), a.to_owned(), b.to_owned())
}

fn prop_suffix(prop: Option<&str>) -> String {
    prop.filter(|p| !p.is_empty()).map(|p| format!(".{p}")).unwrap_or_default()
}

/// The relations proposed, between expected ids, and labels for those with an end that matched
/// nothing (each a false positive).
fn proposed_relations(
    planned: &[Planned],
    mapping: &HashMap<String, String>,
) -> (BTreeSet<Key>, Vec<String>) {
    let mut keys: BTreeSet<Key> = BTreeSet::new();
    let mut loose: Vec<String> = Vec::new();
    for p in planned {
        let mut pairs: Vec<(Option<&str>, Option<&str>, Option<&str>)> = Vec::new();
        if let Some((a, b)) = relation_ends(&p.schema) {
            let side = |name: &str| -> Vec<Option<&str>> {
                match p.links.get(name) {
                    Some(targets) if !targets.is_empty() => {
                        targets.iter().map(|t| Some(t.as_str())).collect()
                    }
                    _ => vec![None],
                }
            };
            for x in side(a) {
                for y in side(b) {
                    pairs.push((None, x, y));
                }
            }
        } else {
            for (prop, targets) in p.links.iter() {
                for t in targets {
                    pairs.push((Some(prop), Some(p.reference.as_str()), Some(t.as_str())));
                }
            }
        }
        for (prop, x, y) in pairs {
            let end = |r: Option<&str>| r.filter(|r| !r.is_empty()).and_then(|r| mapping.get(r));
            match (end(x), end(y)) {
                (Some(a), Some(b)) => {
                    keys.insert(canonical(&p.schema, prop, a, b));
                }
                _ => loose.push(format!(
                    "{}{} with an end that matches nothing expected",
                    p.schema,
                    prop_suffix(prop)
                )),
            }
        }
    }
    (keys, loose)
}

fn fits(key: &Key, rel: &ExpectedRelation) -> bool {
    let (schema, prop, a, b) = key;
    if !rel.schemata.contains(schema) || *prop != rel.prop {
        return false;
    }
    (*a == rel.from && *b == rel.to)
        || (UNDIRECTED.contains(&schema.as_str()) && *b == rel.from && *a == rel.to)
}

fn match_relations(
    planned: &[Planned],
    mapping: &HashMap<String, String>,
    expected: &[ExpectedRelation],
    score: &mut DocScore,
) {
    let (keys, loose) = proposed_relations(planned, mapping);
    for label in loose {
        let first = label.split_once(' ').map_or(label.as_str(), |(f, _)| f);
        let schema = first.split_once('.').map_or(first, |(s, _)| s);
        bucket(&mut score.relations, schema).fp += 1;
        score.spurious.push(label);
    }
    let mut matched: HashSet<usize> = HashSet::new();
    // A BTreeSet of keys is in `(schema, prop or "", from, to)` order: None sorts first, as "" does.
    for key in &keys {
        let idx: Vec<usize> = (0..expected.len()).filter(|&i| fits(key, &expected[i])).collect();
        let optional: Vec<bool> = idx.iter().map(|&i| expected[i].optional).collect();
        let already: Vec<bool> = idx.iter().map(|i| matched.contains(i)).collect();
        let label = format!("{}{} {} -> {}", key.0, prop_suffix(key.1.as_deref()), key.2, key.3);
        let Some(at) = pick(&optional, &already) else {
            bucket(&mut score.relations, &key.0).fp += 1;
            score.spurious.push(label);
            continue;
        };
        let i = idx[at];
        if expected[i].optional {
            matched.insert(i);
        } else if matched.contains(&i) {
            bucket(&mut score.relations, &key.0).fp += 1;
            score.spurious.push(format!("{label} (stated twice)"));
        } else {
            bucket(&mut score.relations, &key.0).tp += 1;
            bucket(&mut score.relations, &expected[i].schemata[0]).found += 1;
            matched.insert(i);
        }
    }
    for (i, r) in expected.iter().enumerate() {
        if !r.optional && !matched.contains(&i) {
            bucket(&mut score.relations, &r.schemata[0]).fn_ += 1;
            score.missed.push(format!(
                "{}{} {} -> {}",
                r.schemata[0],
                prop_suffix(r.prop.as_deref()),
                r.from,
                r.to
            ));
        }
    }
}

// ---- one document ----

/// Score the model's answers for one document, given per chunk as (offset, chunk, extraction).
pub fn score_doc(doc: &Document, extractions: &[Answer]) -> DocScore {
    let mut score = DocScore { doc: doc.name().to_owned(), ..DocScore::default() };
    check_citations(extractions, &mut score);
    let refs: Vec<(usize, &str, &Extraction)> =
        extractions.iter().map(|(o, t, e)| (*o, t.as_str(), e)).collect();
    let planned = plan(&refs).entities;
    let mapping = match_entities(&planned, &doc.expected.entities, &mut score);
    match_relations(&planned, &mapping, &doc.expected.relations, &mut score);
    score
}

/// A document the model couldn't answer for: everything it should have found is missed.
pub fn failed_doc(doc: &Document, error: impl Into<String>) -> DocScore {
    let mut score = score_doc(doc, &[]);
    score.error = Some(error.into());
    score
}

// ---- the corpus ----

/// A dict with text keys in insertion order (`metrics`, `support`).
pub type Ordered<V> = Vec<(String, V)>;

/// `dict.get` on an [`Ordered`].
pub fn get<'a, V>(map: &'a Ordered<V>, key: &str) -> Option<&'a V> {
    map.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    /// e.g. `entity.precision`, `relation.Ownership.recall`.
    pub metrics: Ordered<f64>,
    /// How many items each metric rests on.
    pub support: Ordered<i64>,
}

fn ratio(a: i64, b: i64) -> f64 {
    a as f64 / b as f64
}

fn ratios(prefix: &str, c: &Counts, t: &mut Totals) {
    if c.tp + c.fp != 0 {
        t.metrics.push((format!("{prefix}.precision"), ratio(c.tp, c.tp + c.fp)));
        t.support.push((format!("{prefix}.precision"), c.tp + c.fp));
    }
    if c.found + c.fn_ != 0 {
        t.metrics.push((format!("{prefix}.recall"), ratio(c.found, c.found + c.fn_)));
        t.support.push((format!("{prefix}.recall"), c.found + c.fn_));
    }
}

/// Micro-averaged over the corpus, overall and per schema. A metric with nothing behind it is left
/// out rather than given as 0 or 1.
pub fn totals(scores: &[DocScore]) -> Totals {
    let mut t = Totals::default();
    for kind in ["entity", "relation"] {
        let mut overall = Counts::default();
        let mut by_schema: Table = Vec::new();
        for s in scores {
            for (schema, c) in if kind == "entity" { &s.entities } else { &s.relations } {
                overall.add(c);
                bucket(&mut by_schema, schema).add(c);
            }
        }
        ratios(kind, &overall, &mut t);
        by_schema.sort_by(|a, b| a.0.cmp(&b.0));
        for (schema, c) in &by_schema {
            ratios(&format!("{kind}.{schema}"), c, &mut t);
        }
    }
    let valid: i64 = scores.iter().map(|s| s.citations_valid).sum();
    let total: i64 = scores.iter().map(|s| s.citations_total).sum();
    if total != 0 {
        t.metrics.push(("citation.validity".to_owned(), ratio(valid, total)));
        t.support.push(("citation.validity".to_owned(), total));
    }
    t
}

/// Why this run may not merge (08 §6); empty when it may. Per-schema metrics are compared with the
/// baseline only when both runs have [`MIN_SUPPORT`] items behind them.
pub fn gate(current: &Totals, baseline: Option<&Totals>, errors: usize) -> Vec<String> {
    let mut failures = Vec::new();
    if errors != 0 {
        failures.push(format!("{errors} document(s) could not be scored"));
    }
    for (name, minimum) in THRESHOLDS {
        match get(&current.metrics, name) {
            None => failures.push(format!("{name}: nothing to measure")),
            Some(&value) if value < minimum => {
                failures.push(format!("{name} {} is below {minimum:.2}", fixed(value, 3)));
            }
            Some(_) => {}
        }
    }
    let Some(baseline) = baseline else {
        return failures;
    };
    let mut before: Vec<&(String, f64)> = baseline.metrics.iter().collect();
    before.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, before) in before {
        let now = get(&current.metrics, name);
        let support = |t: &Totals| get(&t.support, name).copied().unwrap_or(0);
        if !OVERALL.contains(&name.as_str())
            && (support(baseline) < MIN_SUPPORT || support(current) < MIN_SUPPORT)
        {
            continue;
        }
        match now {
            None => {
                failures.push(format!("{name}: in the baseline ({}) but not measured now", fixed(*before, 3)))
            }
            Some(&now) if before - now > MAX_DROP + 1e-9 => failures.push(format!(
                "{name} dropped {} from the baseline ({} -> {})",
                fixed(before - now, 3),
                fixed(*before, 3),
                fixed(now, 3)
            )),
            Some(_) => {}
        }
    }
    failures
}

/// Python's `f"{value:.{precision}f}"`: `nan`, `inf` and `-inf` by those names.
pub fn fixed(value: f64, precision: usize) -> String {
    if value.is_nan() {
        "nan".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        format!("{value:.precision$}")
    }
}
