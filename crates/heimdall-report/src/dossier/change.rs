//! What changed in a block since it was put in (pure).
//!
//! What a block shows is kept as a list of [`Fact`]s when it is placed, and compared with the list of
//! today. Order, sources and headings are not facts: the same values from one more tool are no change.

use std::collections::{BTreeMap, BTreeSet};

use heimdall_graph::routes::output::pydantic_time;
use heimdall_timeline::{Estimate, Kind, Span};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::live::{ChainLink, EntityNow, Now, OneChain, Value};

/// Changes told of one block; the rest are counted.
pub const MAX_CHANGES: usize = 100;
/// Values kept of one fact, and characters of each. A digest covers what is cut.
const MAX_VALUES: usize = 30;
const MAX_CHARS: usize = 300;
const MISSING: &str = "missing";

/// One thing a block showed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    /// What it is a fact of; the same one tomorrow.
    pub key: String,
    /// The fact that has to be there for this one: a row, for one of its cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    pub label: String,
    pub values: Vec<String>,
    /// Over all the values in full.
    pub digest: String,
}

/// One difference, as the operator reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub label: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Something else is different that is too long to be told.
    pub more: bool,
}

fn fact(key: impl Into<String>, of: Option<&str>, label: impl Into<String>, values: Vec<String>) -> Fact {
    let values: BTreeSet<String> = values.into_iter().collect();
    let mut digest = Sha256::new();
    for value in &values {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value);
    }
    let values = values.iter().take(MAX_VALUES).map(|v| cut(v)).collect();
    Fact {
        key: key.into(),
        of: of.map(str::to_owned),
        label: label.into(),
        values,
        digest: hex(&digest.finalize()),
    }
}

fn hex(bytes: &[u8]) -> String {
    hex::encode(&bytes[..16.min(bytes.len())])
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(MAX_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn shown(value: &Value) -> String {
    match &value.entity {
        Some(entity) if entity.caption.is_empty() => entity.id.clone(),
        Some(entity) => entity.caption.clone(),
        None => value.text.clone(),
    }
}

fn day(at: Option<OffsetDateTime>) -> String {
    at.map_or_else(|| "open".to_owned(), pydantic_time)
}

fn estimate(e: &Estimate) -> String {
    match (e.earliest, e.latest) {
        (None, None) => "not known".to_owned(),
        (from, to) => format!("{} to {}", day(from), day(to)),
    }
}

/// What a kind of time claim is called.
pub fn claim_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Capture => "Saved by Heimdall",
        Kind::Upload => "Posted",
        Kind::FirstSeen => "Same picture on a dated page",
        Kind::FileMetadata => "Date in the file",
        Kind::SunWindow => "Position of the sun",
        Kind::SceneClue => "Clue in the scene",
        Kind::Imagery => "Street imagery compared with",
    }
}

fn cells(entity: &EntityNow, of: Option<&str>, before: &str) -> Vec<Fact> {
    let key = |name: &str| of.map_or_else(|| name.to_owned(), |of| format!("{of}/{name}"));
    entity
        .props
        .iter()
        .map(|p| fact(key(&p.name), of, format!("{before}{}", p.label), p.values.iter().map(shown).collect()))
        .collect()
}

fn name(caption: &str) -> &str {
    if caption.is_empty() { "(no name)" } else { caption }
}

/// A link in words, without its direction.
pub fn link_words(link: &ChainLink) -> String {
    let label = if link.label.is_empty() { "linked" } else { &link.label };
    if link.values.is_empty() {
        label.to_owned()
    } else {
        format!("same {label}: {}", link.values.join(", "))
    }
}

/// A chain from one end to the other, with an arrow where a link has a direction.
fn chain_words(chain: &OneChain) -> String {
    let mut out = String::new();
    for (n, thing) in chain.things.iter().enumerate() {
        if let Some(links) = n.checked_sub(1).and_then(|n| chain.links.get(n)) {
            let words = links.iter().map(|link| match link.forward {
                Some(true) => format!("{} →", link_words(link)),
                Some(false) => format!("← {}", link_words(link)),
                None => link_words(link),
            });
            out.push_str(&format!(" ({}) ", words.collect::<Vec<_>>().join("; ")));
        }
        out.push_str(name(&thing.is.caption));
    }
    out
}

/// What the block shows, taken apart. None for text, which changes only by the operator's hand.
pub fn facts(now: &Now) -> Vec<Fact> {
    match now {
        Now::Text(_) => Vec::new(),
        Now::Missing(why) => vec![fact(MISSING, None, "Can't be shown", vec![why.clone()])],
        Now::Entity(x) => {
            let mut out = vec![
                fact("=name", None, "Shown as", vec![x.is.caption.clone()]),
                fact("=type", None, "Type", vec![x.kind.clone()]),
            ];
            out.extend(cells(x, None, ""));
            if let Some(location) = &x.location {
                let bundles = location.bundles.iter().map(|b| b.manifest_sha256.clone()).collect();
                out.push(fact("=bundles", None, "Verification bundles", bundles));
            }
            out
        }
        Now::Set(x) => {
            let mut out = vec![fact("=total", None, "Entities in the set", vec![x.total.to_string()])];
            for row in &x.rows {
                let caption = name(&row.is.caption);
                out.push(fact(&row.is.id, None, caption, vec![format!("{caption} ({})", row.kind)]));
                out.extend(cells(row, Some(&row.is.id), &format!("{caption}: ")));
            }
            out
        }
        Now::Chain(x) => {
            let total = if x.more { format!("at least {}", x.total) } else { x.total.to_string() };
            let mut out = vec![
                fact("=total", None, "Chains", vec![total]),
                fact("=both", None, "In both", vec![x.both.to_string()]),
            ];
            let mut told = BTreeSet::new();
            for chain in &x.chains {
                let ids: Vec<&str> = chain.things.iter().map(|thing| thing.is.id.as_str()).collect();
                let key = ids.join(">");
                let end = |thing: Option<&super::live::Station>| {
                    thing.map_or_else(String::new, |thing| name(&thing.is.caption).to_owned())
                };
                let label = format!("{} to {}", end(chain.things.first()), end(chain.things.last()));
                out.push(fact(&key, None, label, vec![chain_words(chain)]));
                // What a relationship says of itself, once for all the chains it is in.
                for (two, link) in chain
                    .things
                    .windows(2)
                    .zip(&chain.links)
                    .flat_map(|(two, links)| links.iter().map(move |link| (two, link)))
                {
                    let Some(relation) = &link.relation else { continue };
                    if !told.insert(relation) {
                        continue;
                    }
                    let between = format!("{}, {}", name(&two[0].is.caption), name(&two[1].is.caption));
                    for prop in &link.props {
                        let values = prop.values.iter().map(shown).collect();
                        let label = format!("{between}: {}", prop.label);
                        out.push(fact(format!("{relation}/{}", prop.name), Some(&key), label, values));
                    }
                }
            }
            out
        }
        Now::Map(x) => {
            let mut out = vec![fact("=total", None, "Places", vec![x.total.to_string()])];
            for place in &x.places {
                let around = place.accuracy_m.map_or_else(String::new, |m| format!(" ± {m} m"));
                let point = format!("{}, {}{around}", place.latitude, place.longitude);
                out.push(fact(&place.is.id, None, name(&place.is.caption), vec![point]));
            }
            out
        }
        Now::Evidence(x) => {
            let archived = x.item.archive_urls.as_object().into_iter().flatten();
            let urls = archived.filter_map(|(_, url)| url.as_str().map(str::to_owned)).collect();
            vec![fact("=archived", None, "Archived copies", urls)]
        }
        Now::Timeline(x) => {
            let mut out = vec![fact("=total", None, "Images and videos", vec![x.total.to_string()])];
            if !x.gone.is_empty() {
                out.push(fact("=gone", None, "No longer on the timeline", x.gone.clone()));
            }
            for item in &x.items {
                let called = item.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&item.sha256);
                out.push(fact(&item.sha256, None, called, vec![estimate(&item.best)]));
                let mut claims: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
                for claim in &item.claims {
                    let span = |w: &Span| format!("{} to {}", day(w.start), day(w.end));
                    let at = claim
                        .stated
                        .clone()
                        .unwrap_or_else(|| claim.windows.iter().map(span).collect::<Vec<_>>().join(", "));
                    claims
                        .entry(claim_name(claim.kind))
                        .or_default()
                        .push(format!("{at} ({})", claim.source));
                }
                for (kind, values) in claims {
                    let key = format!("{}/{kind}", item.sha256);
                    out.push(fact(key, Some(&item.sha256), format!("{called}: {kind}"), values));
                }
            }
            out
        }
    }
}

/// What is different, and how many more differences there are than are told.
pub fn changes(then: &[Fact], now: &[Fact]) -> (Vec<Change>, usize) {
    let missing = |facts: &[Fact]| facts.iter().find(|f| f.key == MISSING).cloned();
    match (missing(then), missing(now)) {
        (Some(_), Some(_)) => return (Vec::new(), 0),
        (None, Some(f)) => {
            return (vec![Change { label: f.label, added: f.values, removed: Vec::new(), more: false }], 0);
        }
        (Some(f), None) => {
            return (vec![Change { label: f.label, added: Vec::new(), removed: f.values, more: false }], 0);
        }
        (None, None) => {}
    }
    let by_key = |facts: &[Fact]| -> BTreeMap<String, Fact> {
        facts.iter().map(|f| (f.key.clone(), f.clone())).collect()
    };
    let (old, new) = (by_key(then), by_key(now));
    // A row that came or went is told as that, not once for each of its cells.
    let both =
        |of: &Option<String>| of.as_ref().is_none_or(|of| old.contains_key(of) && new.contains_key(of));
    let mut out = Vec::new();
    for fact in now {
        match old.get(&fact.key) {
            Some(before) if before.digest == fact.digest => {}
            Some(before) => {
                let not_in = |a: &Fact, b: &Fact| -> Vec<String> {
                    a.values.iter().filter(|v| !b.values.contains(v)).cloned().collect()
                };
                let (added, removed) = (not_in(fact, before), not_in(before, fact));
                let more = (added.is_empty() && removed.is_empty())
                    || before.values.len() == MAX_VALUES
                    || fact.values.len() == MAX_VALUES;
                out.push(Change { label: fact.label.clone(), added, removed, more });
            }
            None if both(&fact.of) && !fact.values.is_empty() => out.push(Change {
                label: fact.label.clone(),
                added: fact.values.clone(),
                removed: Vec::new(),
                more: fact.values.len() == MAX_VALUES,
            }),
            None => {}
        }
    }
    for fact in then.iter().filter(|f| !new.contains_key(&f.key) && both(&f.of) && !f.values.is_empty()) {
        out.push(Change {
            label: fact.label.clone(),
            added: Vec::new(),
            removed: fact.values.clone(),
            more: fact.values.len() == MAX_VALUES,
        });
    }
    let more = out.len().saturating_sub(MAX_CHANGES);
    out.truncate(MAX_CHANGES);
    (out, more)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::dossier::live::{Named, Prop, SetNow};

    fn row(id: &str, caption: &str, role: &[&str]) -> EntityNow {
        let value = |v: &&str| Value { text: (*v).to_owned(), entity: None, sources: Vec::new() };
        let prop = Prop {
            name: "position".into(),
            label: "Position".into(),
            values: role.iter().map(value).collect(),
        };
        EntityNow {
            is: Named { id: id.into(), schema: "Person".into(), caption: caption.into() },
            kind: "Person".into(),
            whole: false,
            props: if role.is_empty() { Vec::new() } else { vec![prop] },
            location: None,
        }
    }

    fn set(rows: Vec<EntityNow>) -> Vec<Fact> {
        let total = i64::try_from(rows.len()).unwrap();
        facts(&Now::Set(SetNow { heading: String::new(), columns: Vec::new(), rows, total }))
    }

    fn told(then: &[Fact], now: &[Fact]) -> Vec<String> {
        let (changes, more) = changes(then, now);
        assert_eq!(more, 0);
        changes
            .into_iter()
            .map(|c| {
                format!("{} +{:?} -{:?}{}", c.label, c.added, c.removed, if c.more { " more" } else { "" })
            })
            .collect()
    }

    #[test]
    fn a_new_row_is_told_once_and_a_changed_cell_by_its_row() {
        let then = set(vec![row("a", "Ada", &["Clerk"]), row("b", "Bo", &["Cook"])]);
        assert_eq!(told(&then, &set(vec![row("b", "Bo", &["Cook"]), row("a", "Ada", &["Clerk"])])), [""; 0]);
        let now = set(vec![row("a", "Ada", &["Clerk", "Judge"]), row("c", "Cy", &["Pilot"])]);
        assert_eq!(
            told(&then, &now),
            [r#"Ada: Position +["Judge"] -[]"#, r#"Cy +["Cy (Person)"] -[]"#, r#"Bo +[] -["Bo (Person)"]"#,]
        );
    }

    #[test]
    fn a_difference_past_the_cut_is_still_one() {
        let long = "x".repeat(MAX_CHARS);
        let (one, two) = (format!("{long}1"), format!("{long}2"));
        let (then, now) = (set(vec![row("a", "Ada", &[&one])]), set(vec![row("a", "Ada", &[&two])]));
        assert_eq!(told(&then, &now), ["Ada: Position +[] -[] more"]);
    }

    #[test]
    fn a_block_that_broke_says_only_that() {
        let then = set(vec![row("a", "Ada", &["Clerk"])]);
        let gone = facts(&Now::Missing("deleted".into()));
        assert_eq!(told(&then, &gone), [r#"Can't be shown +["deleted"] -[]"#]);
        assert_eq!(told(&gone, &then), [r#"Can't be shown +[] -["deleted"]"#]);
        assert_eq!(told(&gone, &gone), [""; 0]);
    }

    #[test]
    fn many_changes_are_counted() {
        let rows = (0..150).map(|n| row(&n.to_string(), "x", &[])).collect();
        let (told, more) = changes(&set(Vec::new()), &set(rows));
        assert_eq!((told.len(), more), (MAX_CHANGES, 51));
    }
}
