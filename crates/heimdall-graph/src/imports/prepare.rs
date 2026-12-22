//! What a batch states, worked out in memory: ids, cleaned values, statement keys and what has to be
//! left out. No database.

use std::collections::{BTreeSet, HashMap, HashSet};

use heimdall_core::canonical::canonical_json;
use heimdall_ftm::{CleanValue, PropertyType, Props, clean_props, model};
use serde_json::json;
use sha1::{Digest, Sha1};

use super::{Batch, BatchEntity, Cell, Place, Problems};
use crate::pytext::{prefix, repr, strip};
use crate::service::{group_props, key_of};

/// An entity the case has under an id of the file.
#[derive(Debug, Clone)]
pub(super) struct Held {
    pub schema: String,
    /// Nothing is stated about it any more, by anyone (a load that was undone): it can become what
    /// the file says it is.
    pub blank: bool,
}

/// An entity to state something about.
pub(super) struct Entity {
    pub id: String,
    pub schema: String,
    pub fingerprint: Option<String>,
    /// As [`Held::blank`], under another schema than now.
    pub blank: bool,
}

pub(super) struct Statement {
    /// Its place in [`Prepared::entities`].
    pub entity: usize,
    pub key: String,
    pub value: CleanValue,
    pub place: Place,
}

pub(super) struct Prepared {
    /// Without duplicates, each after those it refers to.
    pub entities: Vec<Entity>,
    /// Without two of the same key.
    pub statements: Vec<Statement>,
    pub lines: usize,
    pub skipped: usize,
    pub problems: Problems,
}

/// The id an entity of the file gets when nothing identifies it: the same for the same file, or for
/// every file loaded under one source name.
fn import_id(case_id: &str, namespace: &str, id: &str) -> String {
    let key = canonical_json(&json!([case_id, "ftm", namespace, id]));
    format!("hd-i-{}", hex::encode(Sha1::digest(key.as_bytes())))
}

pub(super) fn import_ids(batch: &Batch, case_id: &str, sha256: &str, source: Option<&str>) -> Vec<String> {
    let namespace = source.map_or_else(|| format!("sha256:{sha256}"), |s| format!("source:{s}"));
    batch.entities.iter().map(|e| import_id(case_id, &namespace, &e.id)).collect()
}

/// The id [`super::load`] gives an entity that files loaded under `source` know as `id`, when the case
/// doesn't have it yet: the one its strong identifier gives it, else one made from the source and `id`.
pub fn id_under_source(case_id: &str, source: &str, id: &str, schema: &str, props: &Props) -> String {
    let strong = clean_props(schema, props, Some(&mut |_| {})).ok().and_then(|values| {
        let props = group_props(values.into_iter().map(|v| (v.prop, v.value)));
        heimdall_ftm::strong_key(schema, &props).ok().flatten()?;
        heimdall_ftm::entity_id(case_id, schema, &props).ok()
    });
    strong.unwrap_or_else(|| import_id(case_id, &format!("source:{source}"), id))
}

fn is_reference(entity: &BatchEntity, prop: &str) -> bool {
    entity.schema.get(prop).is_some_and(|p| p.prop_type == PropertyType::Entity && !p.stub)
}

fn references(entity: &BatchEntity) -> impl Iterator<Item = &str> {
    let props = entity.props.iter().filter(|(prop, _)| is_reference(entity, prop));
    props.flat_map(|(_, cells)| cells).map(|cell| strip(&cell.text))
}

/// Every id the load may find in the case: the file's own, those it refers to and those an earlier
/// load would have given.
pub(super) fn ids_to_look_up(batch: &Batch, import_ids: &[String]) -> Vec<String> {
    let wanted: BTreeSet<&str> = batch
        .entities
        .iter()
        .map(|e| e.id.as_str())
        .chain(batch.entities.iter().flat_map(references))
        .chain(import_ids.iter().map(String::as_str))
        // Only what can be one of our ids; anything else is another tool's.
        .filter(|id| id.starts_with("hd-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .collect();
    wanted.into_iter().map(str::to_owned).collect()
}

pub(super) fn prepare(
    batch: Batch,
    case_id: &str,
    evidence_sha256: &str,
    import_ids: &[String],
    in_case: &HashMap<String, Held>,
) -> Prepared {
    let Batch { entities, index, lines, skipped, mut problems, .. } = batch;
    let mut out = Prepared {
        entities: Vec::with_capacity(entities.len()),
        statements: Vec::new(),
        lines,
        skipped,
        problems: Problems::default(),
    };
    let mut by_id: HashMap<String, usize> = HashMap::with_capacity(entities.len());
    let mut keys: HashSet<String> = HashSet::new();
    let mut state = |out: &mut Prepared, at: usize, values: Vec<CleanValue>, places: &Places| {
        for value in values {
            let id = &out.entities[at].id;
            let key = key_of(id, &value.prop, &value.value, "operator", None, Some(evidence_sha256), None);
            if keys.insert(key.clone()) {
                let place = places.of(&value);
                out.statements.push(Statement { entity: at, key, value, place });
            }
        }
    };
    // The entity each one of the file became.
    let mut written: Vec<Option<usize>> = vec![None; entities.len()];
    // References that close a circle: stated once both ends have an id.
    let mut late: Vec<(usize, String, usize, Place)> = Vec::new();
    let (order, circular) = by_reference(&entities, &index);
    for at in order {
        let entity = &entities[at];
        let existing = [&entity.id, &import_ids[at]].into_iter().find_map(|id| in_case.get_key_value(id));
        let schema = match existing {
            Some((id, held)) if !held.blank => match model().common_schema(&held.schema, &entity.schema.name)
            {
                // A more specific schema than the entity has: it keeps its own, and properties only
                // the other one has are reported.
                Ok(_) => held.schema.as_str(),
                Err(_) => {
                    let message =
                        format!("{id} is a {} in this case, not a {}", held.schema, entity.schema.name);
                    problems.add(&entity.place, Some(&entity.id), message);
                    continue;
                }
            },
            _ => entity.schema.name.as_str(),
        };
        let mut props = Props::new();
        let mut places = Places::new(entity);
        for (prop, cells) in &entity.props {
            if !is_reference(entity, prop) {
                places.note(prop, cells.iter().map(|cell| (strip(&cell.text), &cell.place)));
                props.set(prop, cells.iter().map(|cell| cell.text.as_str()));
                continue;
            }
            let mut ids: Vec<(&str, &Place)> = Vec::new();
            for Cell { text, place } in cells {
                let value = strip(text);
                if value.is_empty() {
                    continue;
                }
                let why = match index.get(value) {
                    Some(&to) if to == at => "is the entity itself",
                    Some(&to) if circular.contains(&(at, to)) => {
                        late.push((at, prop.clone(), to, place.clone()));
                        continue;
                    }
                    Some(&to) => match written[to] {
                        Some(target) => {
                            ids.push((&out.entities[target].id, place));
                            continue;
                        }
                        None => "was not imported",
                    },
                    None if in_case.contains_key(value) => {
                        ids.push((value, place));
                        continue;
                    }
                    None => "is neither in the file nor in this case",
                };
                let message = format!("{prop}: {} {why}", repr(prefix(value, 200)));
                problems.add(place, Some(&entity.id), message);
            }
            places.note(prop, ids.iter().copied());
            props.set(prop, ids.into_iter().map(|(id, _)| id));
        }
        let mut report = |message: String| problems.add(&entity.place, Some(&entity.id), message);
        let values = match clean_props(schema, &props, Some(&mut report)) {
            Ok(values) if values.is_empty() => {
                report("no property values to state".to_owned());
                continue;
            }
            Ok(values) => values,
            Err(err) => {
                report(err.to_string());
                continue;
            }
        };
        // The identity comes from what survived cleaning, so a dropped value can't key it.
        let props = group_props(values.iter().map(|v| (v.prop.clone(), v.value.clone())));
        let keyed = match heimdall_ftm::strong_key(schema, &props) {
            Ok(key) => key.is_some(),
            Err(err) => {
                // An entity found by its id needs no key; a new one has to do without.
                if existing.is_none() {
                    report(format!("{err}; kept, but not used to identify the entity"));
                }
                false
            }
        };
        let id = match existing {
            Some((id, _)) => id.clone(),
            None if keyed => {
                heimdall_ftm::entity_id(case_id, schema, &props).unwrap_or_else(|_| import_ids[at].clone())
            }
            None => import_ids[at].clone(),
        };
        let place = *by_id.entry(id.clone()).or_insert_with(|| {
            let fingerprint =
                if keyed { heimdall_ftm::fingerprint(schema, &props).ok().flatten() } else { None };
            let blank = existing.is_some_and(|(_, held)| held.blank && held.schema != schema);
            out.entities.push(Entity { id, schema: schema.to_owned(), fingerprint, blank });
            out.entities.len() - 1
        });
        written[at] = Some(place);
        state(&mut out, place, values, &places);
    }
    for (from, prop, to, place) in late {
        let entity = &entities[from];
        let Some(target) = written[to].map(|to| out.entities[to].id.clone()) else {
            let message = format!("{prop}: {} was not imported", repr(prefix(&entities[to].id, 200)));
            problems.add(&place, Some(&entity.id), message);
            continue;
        };
        let Some(holder) = written[from] else { continue };
        let mut props = Props::new();
        props.set(&prop, [target]);
        let mut report = |message: String| problems.add(&place, Some(&entity.id), message);
        let schema = out.entities[holder].schema.clone();
        if let Ok(values) = clean_props(&schema, &props, Some(&mut report)) {
            state(&mut out, holder, values, &Places { first: place, others: HashMap::new() });
        }
    }
    out.skipped += written.iter().filter(|w| w.is_none()).count();
    out.problems = problems;
    out
}

/// Where each value of an entity stands. Mostly that is one line for all of them.
struct Places {
    first: Place,
    others: HashMap<(String, String), Place>,
}

impl Places {
    fn new(entity: &BatchEntity) -> Self {
        Self { first: entity.place.clone(), others: HashMap::new() }
    }

    fn note<'a>(&mut self, prop: &str, values: impl Iterator<Item = (&'a str, &'a Place)>) {
        // The same value again keeps the place it was first at, which may be the entity's first line.
        let mut seen: HashSet<&str> = HashSet::new();
        for (value, place) in values {
            if seen.insert(value) && *place != self.first {
                self.others.insert((prop.to_owned(), value.to_owned()), place.clone());
            }
        }
    }

    fn of(&self, value: &CleanValue) -> Place {
        if self.others.is_empty() {
            return self.first.clone();
        }
        let key = (value.prop.clone(), value.raw.clone());
        self.others.get(&key).unwrap_or(&self.first).clone()
    }
}

/// The entities so that each comes after those it refers to, and the references that can't be
/// kept that way because they close a circle.
fn by_reference(
    entities: &[BatchEntity],
    index: &HashMap<String, usize>,
) -> (Vec<usize>, BTreeSet<(usize, usize)>) {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let targets: Vec<Vec<usize>> =
        entities.iter().map(|e| references(e).filter_map(|id| index.get(id).copied()).collect()).collect();
    let mut state = vec![State::New; entities.len()];
    let mut order = Vec::with_capacity(entities.len());
    let mut circular = BTreeSet::new();
    for start in 0..entities.len() {
        if state[start] != State::New {
            continue;
        }
        state[start] = State::Open;
        let mut stack = vec![(start, 0)];
        while let Some((at, next)) = stack.last_mut() {
            let (at, to) = (*at, targets[*at].get(*next).copied());
            *next += 1;
            match to {
                None => {
                    state[at] = State::Done;
                    order.push(at);
                    stack.pop();
                }
                Some(to) if state[to] == State::New => {
                    state[to] = State::Open;
                    stack.push((to, 0));
                }
                Some(to) if state[to] == State::Open && to != at => {
                    circular.insert((at, to));
                }
                Some(_) => {}
            }
        }
    }
    (order, circular)
}
