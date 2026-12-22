//! GRAPH-011 and GRAPH-012: random searches, chains and rankings over a random graph, each compared
//! with a second implementation that reads the tables whole and goes through them entity by entity.
//! It shares only the FollowTheMoney model with the crate, and what matches across cases
//! (GRAPH-006). Skipped without the test Postgres (docs/08 §8).
//! `HEIMDALL_EXPLORE_SEED` tries another graph and other searches.
#![allow(clippy::unwrap_used)]

mod kit;

use std::collections::{BTreeMap, BTreeSet};

use heimdall_explore::chains::{self, Hub};
use heimdall_explore::query::{Chains, Connected, Count, Set, View};
use heimdall_explore::run::{self, Asked};
use heimdall_explore::{ExploreError, connected, same};
use heimdall_ftm::{PropertyType, model, pivot_forms, value_norm};
use heimdall_graph::crosscase::cross_case_matches;
use heimdall_graph::service::{Source, retract_statement};
use heimdall_store::testing::TestDatabase;
use kit::{Kit, model_says, tool};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// Numbers that look random and are the same each time (SplitMix64).
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        usize::try_from((z ^ (z >> 31)) % u64::try_from(sides).unwrap()).unwrap()
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.roll(n) == 0
    }

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }

    fn some<T: Clone>(&mut self, of: &[T], most: usize) -> Vec<T> {
        (0..=self.roll(most)).map(|_| self.pick(of).clone()).collect()
    }
}

const CASES: [&str; 3] = ["c1", "c2", "c3"];
const NAMES: [&str; 6] = ["Anna Lind", "ANNA  lind", "Boris", "Quay_Ltd", "50% Dock", "Zoë"];
const DATES: [&str; 8] =
    ["1979", "1980", "1980-02", "1980-02-29", "1980-05-17", "1980-12", "1981-01-01", "1980-05-17T12:00:00"];
const NUMBERS: [&str; 6] = ["1", "9.5", "10", "-3", "1,250", "60"];
const COUNTRIES: [&str; 3] = ["ru", "de", "fr"];
const SOURCES: [&str; 4] = ["ti_a", "ti_b", "operator", "ai_extract"];
const EMAILS: [&str; 5] =
    ["a@mail.example", "A@mail.example", "b@mail.example", "office@quay.example", "c@mail.example"];
const PHONES: [&str; 4] = ["+4930123456", "+49 30 123456", "+4930999999", "+79161234567"];
const CODES: [&str; 3] = ["529900T8BM49AURSDO55", "5493001KJTIIGC8Y1R12", "HWUPKR0MPOU8FGXBT394"];
const NOTES: [&str; 3] = ["Seen at the QUAY", "a_b", "nothing of note"];

fn source(dice: &mut Dice) -> Source {
    match dice.roll(9) {
        0..3 => tool("ti_a"),
        3..6 => Source { confidence: 0.6, ..tool("ti_b") },
        6 => Source::operator(),
        _ => model_says(dice.pick(&["proposed", "accepted", "rejected"])),
    }
}

/// A graph of three cases with links, merges, suggestions, a model's words and retractions.
async fn grown(kit: &Kit, dice: &mut Dice) {
    for case in CASES {
        kit.case(case, &format!("Case {case}")).await;
        let mut things: Vec<(String, &str)> = Vec::new();
        for _ in 0..28 {
            let schema =
                *dice.pick(&["Person", "Person", "Company", "Organization", "RealEstate", "UserAccount"]);
            let mut props = json!({});
            if schema == "UserAccount" {
                props["username"] = json!(dice.pick(&NAMES));
                let owners: Vec<_> =
                    things.iter().filter(|(_, s)| *s != "UserAccount" && *s != "RealEstate").collect();
                if !owners.is_empty() && !dice.one_in(4) {
                    props["owner"] = json!(dice.pick(&owners).0);
                }
            } else {
                props["name"] = json!(dice.some(&NAMES, 2));
                props["country"] = json!(dice.some(&COUNTRIES, 1));
            }
            match schema {
                "Person" => props["birthDate"] = json!(dice.some(&DATES, 2)),
                "Company" => props["incorporationDate"] = json!(dice.pick(&DATES)),
                "RealEstate" => props["amount"] = json!(dice.some(&NUMBERS, 1)),
                _ => {}
            }
            if dice.one_in(3) {
                props["notes"] = json!(dice.pick(&NOTES));
            }
            if schema != "RealEstate" && dice.one_in(4) {
                props["email"] = json!(dice.pick(&EMAILS));
            }
            if schema != "RealEstate" && dice.one_in(6) {
                props["phone"] = json!(dice.some(&PHONES, 1));
            }
            if schema == "Company" && dice.one_in(3) {
                props["leiCode"] = json!(dice.pick(&CODES));
            }
            let id = kit.say(None, case, schema, props, &source(dice)).await;
            if dice.one_in(3) && schema != "UserAccount" {
                // Something new each time: saying only what is known already is refused.
                let alias = format!("{} {}", dice.pick(&NAMES), things.len());
                let more = json!({"alias": alias, "country": dice.pick(&COUNTRIES)});
                kit.say(Some(&id), case, schema, more, &source(dice)).await;
            }
            things.push((id, schema));
        }
        let owners: Vec<&String> = things
            .iter()
            .filter(|(_, s)| ["Person", "Company", "Organization"].contains(s))
            .map(|(id, _)| id)
            .collect();
        let assets: Vec<&String> =
            things.iter().filter(|(_, s)| ["Company", "RealEstate"].contains(s)).map(|(id, _)| id).collect();
        let people: Vec<&String> = things.iter().filter(|(_, s)| *s == "Person").map(|(id, _)| id).collect();
        for _ in 0..14 {
            let share = dice.pick(&NUMBERS);
            let props =
                json!({"owner": dice.pick(&owners), "asset": dice.pick(&assets), "percentage": share});
            kit.say(None, case, "Ownership", props, &source(dice)).await;
        }
        for _ in 0..6 {
            let props = json!({"person": dice.pick(&people), "relative": dice.pick(&people)});
            kit.say(None, case, "Family", props, &source(dice)).await;
        }
        for _ in 0..8 {
            let schema = *dice.pick(&["Person", "Company"]);
            let same: Vec<&String> = things.iter().filter(|(_, s)| *s == schema).map(|(id, _)| id).collect();
            if same.is_empty() {
                continue;
            }
            let (a, b) = (*dice.pick(&same), *dice.pick(&same));
            let mut tx = kit.db.begin().await.unwrap();
            let roots = heimdall_graph::service::roots_of(&mut tx, [a, b]).await.unwrap();
            drop(tx);
            if roots[a] == roots[b] {
                continue;
            }
            if dice.one_in(2) {
                let merge = kit.merge(a, b).await;
                if dice.one_in(4) {
                    kit.undo(&merge).await;
                }
            } else {
                let status = *dice.pick(&["open", "open", "rejected"]);
                kit.sql(
                    "INSERT INTO graph.merge_suggestion (id, case_id, entity_a, entity_b, reason, score, status)
                     VALUES (left(gen_random_uuid()::text, 26), $1, least($2, $3), greatest($2, $3), 'r', 0.5, $4)
                     ON CONFLICT DO NOTHING",
                    &[case, a, b, status],
                )
                .await;
            }
        }
    }
    // What the operator says of two in different cases; what can't be said is refused.
    let mut tx = kit.db.begin().await.unwrap();
    let all: Vec<String> =
        sqlx::query_scalar("SELECT id FROM graph.entity ORDER BY id").fetch_all(&mut *tx).await.unwrap();
    let mut alike = Vec::new();
    for case in CASES {
        let found = cross_case_matches(&mut tx, case, None, usize::MAX).await.unwrap().items;
        alike.extend(found.into_iter().map(|found| (found.entity.id, found.other.id)));
    }
    for _ in 0..60 {
        let (a, b) = match dice.one_in(3) && !alike.is_empty() {
            true => dice.pick(&alike).clone(),
            false => (dice.pick(&all).clone(), dice.pick(&all).clone()),
        };
        match same::state(&mut tx, &a, &b, dice.one_in(2), "").await {
            Ok(_) | Err(ExploreError::Refused { .. }) => {}
            Err(error) => panic!("{error:?}"),
        }
    }
    tx.commit().await.unwrap();
    // Half of the operator's words came in with a file.
    kit.sql("UPDATE graph.statement SET import_only = true WHERE origin = 'operator' AND id % 2 = 0", &[])
        .await;
    // Take back one in nine, more of what a model said, and all that some merged entities said
    // themselves: those are there only by what was merged into them.
    let said: Vec<(i64, bool, bool)> = sqlx::query_as(
        "SELECT st.id, st.origin = 'ai', EXISTS (SELECT 1 FROM graph.entity e WHERE e.merged_into = st.entity_id)
         FROM graph.statement st WHERE st.retracted_at IS NULL ORDER BY st.id",
    )
    .fetch_all(kit.db.pool())
    .await
    .unwrap();
    for (id, model, kept) in said {
        if dice.one_in(if kept || model { 2 } else { 9 }) {
            let mut tx = kit.db.begin().await.unwrap();
            retract_statement(&mut tx, id, "operator", None).await.unwrap();
            tx.commit().await.unwrap();
        } else {
            let (first, more) = (dice.roll(20) + 1, dice.roll(8));
            sqlx::query(
                "UPDATE graph.statement SET first_seen = make_timestamptz(2026, 12, $2, 10, 0, 0, 'UTC'),
                        last_seen = make_timestamptz(2026, 12, $2 + $3, 22, 0, 0, 'UTC') WHERE id = $1",
            )
            .bind(id)
            .bind(i32::try_from(first).unwrap())
            .bind(i32::try_from(more).unwrap())
            .execute(kit.db.pool())
            .await
            .unwrap();
        }
    }
}

// --- the second implementation --------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Entity {
    id: String,
    case_id: String,
    schema: String,
    base_schema: String,
    merged_into: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Statement {
    entity_id: String,
    prop: String,
    prop_type: String,
    value: String,
    source: String,
    origin: String,
    confidence: f32,
    first_day: String,
    last_day: String,
    ai_status: Option<String>,
    import_only: bool,
    retracted: bool,
}

#[derive(sqlx::FromRow)]
struct Edge {
    entity_id: String,
    source_id: String,
    target_id: String,
    rel_entity_id: Option<String>,
    schema: String,
    prop: Option<String>,
    directed: bool,
}

struct World {
    entities: BTreeMap<String, Entity>,
    /// What each entity shows, by its root.
    said: BTreeMap<String, Vec<Statement>>,
    edges: Vec<Edge>,
    suggested: BTreeSet<String>,
    /// The same thing in two cases, both ways, with why.
    same: BTreeMap<(String, String), &'static str>,
}

fn texts(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().map(|v| v.as_str().unwrap()).collect()
}

/// The first and the last second a date can be, as numbers that sort by time.
fn moments(text: &str) -> (u64, u64) {
    let parts: Vec<u64> = text.split(['-', 'T', ':']).map(|part| part.parse().unwrap()).collect();
    let pack = |rest: [u64; 5]| {
        (0..6)
            .fold(0, |sum, n| sum * 100 + parts.get(n).copied().unwrap_or_else(|| rest[n.saturating_sub(1)]))
    };
    (pack([1, 1, 0, 0, 0]), pack([12, 31, 23, 59, 59]))
}

impl World {
    async fn read(kit: &Kit) -> Self {
        let pool = kit.db.pool();
        let entities: Vec<Entity> =
            sqlx::query_as("SELECT id, case_id, schema, base_schema, merged_into FROM graph.entity")
                .fetch_all(pool)
                .await
                .unwrap();
        let said: Vec<Statement> = sqlx::query_as(
            "SELECT entity_id, prop, prop_type, value, coalesce(adapter, origin) AS source, origin, confidence,
                    to_char(first_seen AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS first_day,
                    to_char(last_seen AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS last_day,
                    ai_status, import_only, retracted_at IS NOT NULL AS retracted FROM graph.statement",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let edges = sqlx::query_as(
            "SELECT entity_id, source_id, target_id, rel_entity_id, schema, prop, directed FROM graph.edge",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let suggested: Vec<String> = sqlx::query_scalar(
            "SELECT unnest(ARRAY[entity_a, entity_b]) FROM graph.merge_suggestion WHERE status = 'open'",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let entities = entities.into_iter().map(|e| (e.id.clone(), e)).collect();
        let mut same = BTreeMap::new();
        let mut tx = kit.db.begin().await.unwrap();
        for case in CASES {
            for found in cross_case_matches(&mut tx, case, None, usize::MAX).await.unwrap().items {
                same.insert((found.entity.id, found.other.id), found.reason);
            }
        }
        drop(tx);
        let mut world = Self { entities, said: BTreeMap::new(), edges, suggested: BTreeSet::new(), same };
        world.suggested = suggested.iter().map(|id| world.root(id).to_owned()).collect();
        for st in said {
            let root = world.root(&st.entity_id).to_owned();
            world.said.entry(root).or_default().push(st);
        }
        world
    }

    fn root<'a>(&'a self, id: &'a str) -> &'a str {
        match self.entities.get(id).and_then(|e| e.merged_into.as_deref()) {
            Some(into) => self.root(into),
            None => id,
        }
    }

    fn live(&self, id: &str) -> impl Iterator<Item = &Statement> {
        let said = self.said.get(id).into_iter().flatten();
        said.filter(|st| !st.retracted && st.ai_status.as_deref().is_none_or(|s| s == "accepted"))
    }

    fn members(&self, set: &Value) -> BTreeSet<String> {
        let roots = self.entities.values().filter(|e| e.merged_into.is_none());
        let alive = roots.filter(|e| self.live(&e.id).next().is_some());
        alive.filter(|e| self.has(set, &e.id)).map(|e| e.id.clone()).collect()
    }

    /// Whether the set has the entity, if it is alive.
    fn has(&self, set: &Value, id: &str) -> bool {
        if set.get("ids").is_some() {
            return texts(&set["ids"]).into_iter().any(|given| self.root(given) == id);
        }
        let find = &set["find"];
        let link = model().get(&self.entities[id].schema).unwrap().edge;
        link == (find["of"] == "links")
            && find["where"].as_array().unwrap().iter().all(|t| self.passes(t, id))
    }

    fn passes(&self, test: &Value, id: &str) -> bool {
        let (kind, test) = test.as_object().unwrap().iter().next().unwrap();
        let entity = &self.entities[id];
        let any = |tests: &Value, id: &str| tests.as_array().unwrap().iter().any(|t| self.passes(t, id));
        match kind.as_str() {
            "type" => {
                let schema = model().get(&entity.schema).unwrap();
                texts(&test["is"])
                    .into_iter()
                    .any(|name| if test["exact"] == true { schema.name == name } else { schema.is_a(name) })
            }
            "case" => texts(test).contains(&entity.case_id.as_str()),
            "value" => self.live(id).any(|st| self.like(test, st)),
            "linked" => self.linked(test, id),
            "mark" => texts(test).into_iter().any(|mark| {
                let mut said = self.said.get(id).into_iter().flatten().filter(|st| !st.retracted);
                match mark {
                    "needs_you" => self.suggested.contains(id),
                    "not_checked" => said.any(|st| st.ai_status.as_deref() == Some("proposed")),
                    "ruled_out" => said.any(|st| st.ai_status.as_deref() == Some("rejected")),
                    _ => said.any(|st| {
                        (st.origin == "operator" && !st.import_only)
                            || st.ai_status.as_deref() == Some("accepted")
                    }),
                }
            }),
            "in" => self.has(test, id),
            "all" => test.as_array().unwrap().iter().all(|t| self.passes(t, id)),
            "any" => any(test, id),
            "not" => !self.passes(test, id),
            other => panic!("{other}"),
        }
    }

    fn like(&self, test: &Value, st: &Statement) -> bool {
        let base = model().get(&self.entities[&st.entity_id].base_schema).unwrap();
        let prop = base.get(&st.prop).unwrap();
        let norm = value_norm(base, prop, &st.value);
        let listed = |name: &str, held: &str| test.get(name).is_none_or(|list| texts(list).contains(&held));
        let same = |given: &str| {
            if st.prop_type == "entity" {
                return self.root(given) == self.root(&st.value);
            }
            let clean = PropertyType::from_name(&st.prop_type).unwrap().clean(given);
            let mut forms: Vec<String> = [Some(given.to_owned()), clean].into_iter().flatten().collect();
            let Some(norm) = &norm else { return forms.contains(&st.value) };
            if test.get("props").is_none() {
                forms = forms.iter().flat_map(|text| pivot_forms(text)).collect();
                return forms.contains(norm);
            }
            forms.iter().any(|text| value_norm(base, prop, text).as_ref() == Some(norm))
        };
        let text = norm.clone().unwrap_or_else(|| st.value.to_lowercase());
        let part = |name: &str| test[name].as_str().map(|part| part.to_lowercase());
        let days = |name: &str, day: &str| {
            let end = |end: &str| test[name][end].as_str().map(str::to_owned);
            end("from").is_none_or(|from| *day >= *from) && end("to").is_none_or(|to| *day <= *to)
        };
        listed("props", &st.prop)
            && listed("kinds", &st.prop_type)
            && test.get("is").is_none_or(|is| texts(is).into_iter().any(same))
            && part("contains").is_none_or(|part| st.prop_type != "entity" && text.contains(&part))
            && part("starts_with").is_none_or(|part| st.prop_type != "entity" && text.starts_with(&part))
            && self.between(test, st)
            && test.get("sources").is_none_or(|s| texts(s).iter().any(|s| *s == st.source || *s == st.origin))
            && test["min_confidence"].as_f64().is_none_or(|min| f64::from(st.confidence) >= min - 1e-6)
            && days("first_seen", &st.first_day)
            && days("last_seen", &st.last_day)
    }

    fn between(&self, test: &Value, st: &Statement) -> bool {
        let (from, to) = (&test["from"], &test["to"]);
        if from.is_number() || to.is_number() {
            let named = test.get("props").is_some();
            let Ok(value) = st.value.replace(',', "").parse::<f64>() else { return false };
            return (st.prop_type == "number" || named && st.prop_type == "string")
                && from.as_f64().is_none_or(|from| value >= from)
                && to.as_f64().is_none_or(|to| value <= to);
        }
        if from.is_null() && to.is_null() {
            return true;
        }
        if st.prop_type != "date" {
            return false;
        }
        let (first, last) = moments(&st.value);
        let (low, high) = if test["maybe"] == true { (last, first) } else { (first, last) };
        from.as_str().is_none_or(|from| low >= moments(from).0)
            && to.as_str().is_none_or(|to| high <= moments(to).1)
    }

    fn linked(&self, test: &Value, id: &str) -> bool {
        let mut far = BTreeSet::new();
        for edge in self.edges.iter().filter(|edge| edge.source_id != edge.target_id) {
            for (near, other, way) in
                [(&edge.source_id, &edge.target_id, "out"), (&edge.target_id, &edge.source_id, "in")]
            {
                let direction = test["direction"].as_str().unwrap_or("either");
                let alive = |id: &str| self.live(id).next().is_some();
                let itself = |tests: &Value| {
                    let Some(rel) = &edge.rel_entity_id else { return false };
                    let rel = self.root(rel);
                    alive(rel) && tests.as_array().unwrap().iter().all(|t| self.passes(t, rel))
                };
                if near == id
                    && (direction == "either" || direction == way || !edge.directed)
                    && by(test, edge)
                    && test.get("to").is_none_or(|to| alive(other) && self.has(to, other))
                    && test.get("link").is_none_or(itself)
                {
                    far.insert(other.as_str());
                }
            }
        }
        far.len() >= usize::try_from(test["at_least"].as_u64().unwrap_or(1)).unwrap()
    }

    /// The set as a chain sees it: its things.
    fn things(&self, set: &Value) -> BTreeSet<String> {
        let mut found = self.members(set);
        found.retain(|id| !self.is_link(id));
        found
    }

    fn is_link(&self, id: &str) -> bool {
        model().get(&self.entities[id].schema).unwrap().edge
    }

    /// Every link a question about chains lets count, between two different entities, with its kind
    /// and its name: a relationship's is its entity.
    fn links(&self, asked: &Value) -> Vec<(&str, &str, Named)> {
        let mut out = Vec::new();
        for edge in self.edges.iter().filter(|edge| edge.source_id != edge.target_id && by(asked, edge)) {
            let name = match &edge.prop {
                Some(prop) => ("property", prop.clone()),
                None => ("relation", edge.entity_id.clone()),
            };
            out.push((edge.source_id.as_str(), edge.target_id.as_str(), name));
        }
        for (value, holders) in self.held(asked) {
            if holders.len() <= hub(asked) {
                for a in &holders {
                    out.extend(
                        holders.iter().filter(|b| a < *b).map(|b| (*a, *b, ("value", value.2.clone()))),
                    );
                }
            }
        }
        if asked["across"] != false {
            let once = self.same.iter().filter(|((a, b), _)| a < b);
            out.extend(once.map(|((a, b), why)| (a.as_str(), b.as_str(), ("same", (*why).to_owned()))));
        }
        out
    }

    /// Who holds each value of the properties a question about chains compares, by case and kind.
    fn held(&self, asked: &Value) -> BTreeMap<(&str, &str, String), BTreeSet<&str>> {
        let shared = match asked.get("shared") {
            Some(shared) => texts(shared),
            None if asked.get("by").is_none() => vec!["email", "phone", "username", "leiCode"],
            None => Vec::new(),
        };
        let mut out: BTreeMap<_, BTreeSet<&str>> = BTreeMap::new();
        for id in self.said.keys() {
            for st in self.live(id).filter(|st| shared.contains(&st.prop.as_str())) {
                let base = model().get(&self.entities[&st.entity_id].base_schema).unwrap();
                let norm = value_norm(base, base.get(&st.prop).unwrap(), &st.value).unwrap_or_default();
                let case = self.entities[id].case_id.as_str();
                if !norm.is_empty() {
                    out.entry((case, st.prop_type.as_str(), norm)).or_default().insert(id);
                }
            }
        }
        out
    }

    fn degree(&self, asked: &Value, id: &str) -> usize {
        let edges = self.edges.iter().filter(|edge| edge.source_id != edge.target_id && by(asked, edge));
        edges.filter(|edge| edge.source_id == id || edge.target_id == id).count()
    }

    /// Every chain of up to `most` links, by length: all ways are tried.
    fn chains(&self, asked: &Value, most: usize) -> BTreeSet<(usize, Vec<String>)> {
        let from = self.things(&asked["from"]);
        let to = asked.get("to").map_or_else(|| from.clone(), |to| self.things(to));
        let avoid = asked.get("avoid").map(|avoid| self.members(avoid)).unwrap_or_default();
        let through: Vec<&str> = texts(&asked["through"]).into_iter().map(|id| self.root(id)).collect();
        let mut near: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (a, b, _) in self.links(asked) {
            near.entry(a).or_default().insert(b);
            near.entry(b).or_default().insert(a);
        }
        let way: BTreeSet<&str> = near
            .keys()
            .copied()
            .filter(|id| !from.contains(*id) && !to.contains(*id) && !avoid.contains(*id))
            .filter(|id| self.live(id).next().is_some() && !self.is_link(id))
            .filter(|id| through.contains(id) || self.degree(asked, id) <= hub(asked))
            .collect();
        let mut out = BTreeSet::new();
        let mut open: Vec<Vec<&str>> = from.iter().map(|id| vec![id.as_str()]).collect();
        while let Some(chain) = open.pop() {
            for next in near.get(chain[chain.len() - 1]).into_iter().flatten().copied() {
                if chain.contains(&next) {
                    continue;
                }
                let longer = [&chain[..], &[next]].concat();
                // Both ways round it is one chain, from the end that comes first.
                let twice = from.contains(next) && to.contains(chain[0]) && next < chain[0];
                if to.contains(next) && !twice {
                    out.insert((chain.len(), longer.iter().map(|id| (*id).to_owned()).collect()));
                }
                if way.contains(next) && chain.len() < most {
                    open.push(longer);
                }
            }
        }
        out
    }
}

/// The kind of a link and what tells it from others of its kind.
type Named = (&'static str, String);

fn hub(asked: &Value) -> usize {
    usize::try_from(asked["hub"].as_u64().unwrap_or(100)).unwrap()
}

/// Whether a test or a question lets the edge count.
fn by(asked: &Value, edge: &Edge) -> bool {
    let named = |name: &str| match (name.split_once(':'), &edge.prop) {
        (Some((schema, prop)), Some(held)) => prop == held && model().get(&edge.schema).unwrap().is_a(schema),
        (None, Some(held)) => name == held,
        (None, None) => model().get(&edge.schema).unwrap().is_a(name),
        (Some(_), None) => false,
    };
    asked.get("by").is_none_or(|names| texts(names).into_iter().any(named))
}

/// The set with every open start in it replaced by `from`.
fn filled(set: &Value, from: &Value) -> Value {
    match set {
        Value::Object(map) if map.contains_key("start") => from.clone(),
        Value::Object(map) => map.iter().map(|(key, value)| (key.clone(), filled(value, from))).collect(),
        Value::Array(list) => list.iter().map(|value| filled(value, from)).collect(),
        other => other.clone(),
    }
}

// --- random searches ------------------------------------------------------------------------------

struct Asker<'a> {
    dice: Dice,
    ids: &'a [String],
    /// Those that are in the graph and aren't relationships.
    things: &'a [String],
    /// Sets can be the open start of a search.
    open: bool,
}

impl Asker<'_> {
    fn set(&mut self, depth: usize) -> Value {
        if self.open && depth < 3 && self.dice.one_in(2) {
            return json!({"start": {}});
        }
        if self.dice.one_in(6) {
            return json!({"ids": self.dice.some(self.ids, 40)});
        }
        let tests: Vec<Value> = (0..self.dice.roll(3)).map(|_| self.test(depth)).collect();
        if self.dice.one_in(8) {
            json!({"find": {"of": "links", "where": tests}})
        } else {
            json!({"find": {"where": tests}})
        }
    }

    fn test(&mut self, depth: usize) -> Value {
        let kinds = if depth == 0 { 7 } else { 12 };
        match self.dice.roll(kinds) {
            0 => {
                let some = ["Person", "LegalEntity", "Company", "Asset", "Thing", "UserAccount", "Interest"];
                json!({"type": {"is": self.dice.some(&some, 1), "exact": self.dice.one_in(4)}})
            }
            1 => json!({"case": self.dice.some(&CASES, 1)}),
            2 => json!({"mark": self.dice.some(&["needs_you", "not_checked", "checked", "ruled_out"], 1)}),
            3..7 => json!({"value": self.value()}),
            7 | 8 => json!({"linked": self.link(depth - 1)}),
            9 => json!({"in": self.set(depth - 1)}),
            10 => json!({"not": self.test(depth - 1)}),
            _ => {
                let key = *self.dice.pick(&["all", "any", "any"]);
                let tests: Vec<Value> = (0..=self.dice.roll(3)).map(|_| self.test(depth - 1)).collect();
                json!({key: tests})
            }
        }
    }

    fn value(&mut self) -> Value {
        let dice = &mut self.dice;
        let mut test = match dice.roll(10) {
            0 => json!({"props": ["name"], "is": dice.some(&NAMES, 1)}),
            1 => json!({"is": dice.some(&NAMES, 1)}),
            2 => json!({"props": ["country"], "is": [dice.pick(&["ru", "Germany", "fr"])]}),
            3 => json!({"contains": dice.pick(&["quay", "ND", "%", "_", "o"])}),
            4 => json!({"kinds": ["name"], "starts_with": dice.pick(&["an", "50%", "q"])}),
            5 => {
                let mut test = json!({"maybe": dice.one_in(2)});
                if dice.one_in(2) {
                    test["props"] = json!(["birthDate"]);
                }
                let (a, b) = (*dice.pick(&DATES), *dice.pick(&DATES));
                let (a, b) = if moments(a).0 <= moments(b).1 { (a, b) } else { (b, a) };
                let which = dice.roll(3);
                if which != 0 {
                    test["from"] = json!(a);
                }
                if which != 1 {
                    test["to"] = json!(b);
                }
                test
            }
            6 => {
                let props: &[&str] =
                    dice.pick(&[&[][..], &["amount"], &["percentage"], &["percentage", "amount"]]);
                let mut test = json!({"from": dice.pick(&[-5, 0, 9, 10])});
                if dice.one_in(2) {
                    test["to"] = json!(dice.pick(&[10.0, 59.5, 1250.0]));
                }
                if !props.is_empty() {
                    test["props"] = json!(props);
                }
                test
            }
            7 => json!({"props": ["owner"], "is": dice.some(self.ids, 60)}),
            8 => json!({"props": dice.some(&["birthDate", "country", "notes", "owner"], 1)}),
            _ => json!({"min_confidence": dice.pick(&[0.6, 0.65, 0.7, 1.0])}),
        };
        if self.dice.one_in(3) {
            test["sources"] = json!(self.dice.some(&SOURCES, 1));
        }
        if self.dice.one_in(6) {
            let day = |n: usize| format!("2026-12-{:02}", n + 1);
            let from = self.dice.roll(20);
            let key = *self.dice.pick(&["first_seen", "last_seen"]);
            test[key] = json!({"from": day(from), "to": day(from + self.dice.roll(8))});
        }
        test
    }

    fn link(&mut self, depth: usize) -> Value {
        let mut test = json!({});
        if !self.dice.one_in(4) {
            test["to"] = self.set(depth);
        }
        if self.dice.one_in(2) {
            let by = ["Ownership", "Interest", "Family", "owner", "UserAccount:owner"];
            test["by"] = json!(self.dice.some(&by, 1));
        }
        if self.dice.one_in(2) {
            test["direction"] = json!(self.dice.pick(&["in", "out", "either"]));
        }
        if self.dice.one_in(4) {
            test["link"] = json!([{"value": self.value()}]);
        }
        if self.dice.one_in(4) {
            test["at_least"] = json!(2);
        }
        test
    }

    /// A set to look for chains from: few, or some of a kind.
    fn end(&mut self) -> Value {
        if self.dice.one_in(3) { self.set(1) } else { json!({"ids": self.dice.some(self.things, 5)}) }
    }

    fn chains(&mut self) -> Value {
        let mut asked = json!({"from": self.end(), "limit": 100});
        if !self.dice.one_in(6) {
            asked["to"] = self.end();
        }
        if self.dice.one_in(5) {
            let by = ["Ownership", "Interest", "Family", "owner", "UserAccount:owner"];
            asked["by"] = json!(self.dice.some(&by, 3));
        }
        if self.dice.one_in(3) {
            let some = ["email", "phone", "username", "country", "name", "leiCode"];
            asked["shared"] = json!(self.dice.some(&some, 2));
        }
        if self.dice.one_in(4) {
            asked["across"] = json!(false);
        }
        if !self.dice.one_in(3) {
            asked["hub"] = json!(self.dice.roll(10) + 2);
        }
        if self.dice.one_in(4) {
            asked["through"] = json!(self.dice.some(self.ids, 40));
        }
        if self.dice.one_in(4) {
            asked["avoid"] = self.set(1);
        }
        if self.dice.one_in(3) {
            asked["max_links"] = json!(self.dice.roll(5) + 1);
        }
        if self.dice.one_in(3) {
            asked["longer"] = json!(self.dice.roll(3));
        }
        asked
    }
}

async fn members(tx: &mut sqlx::PgConnection, set: &Value) -> BTreeSet<String> {
    let read: Set = serde_json::from_value(set.clone()).unwrap();
    // As written, it says the same.
    assert_eq!(serde_json::from_value::<Set>(serde_json::to_value(&read).unwrap()).unwrap(), read);
    let asked = Asked::new(tx, &read, &[], None).await.unwrap_or_else(|e| panic!("{set}: {e:?}"));
    let (found, total) = run::members(tx, &asked, 10_000).await.unwrap_or_else(|e| panic!("{set}: {e:?}"));
    assert_eq!(usize::try_from(total).unwrap(), found.len());
    found.into_iter().map(|m| m.id).collect()
}

#[tokio::test]
async fn graph011_random_searches_find_what_a_second_implementation_finds() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = Kit::new(db.runtime());
    let seed = std::env::var("HEIMDALL_EXPLORE_SEED").map_or(20_261_222, |seed| seed.parse().unwrap());
    let mut dice = Dice(seed);
    grown(&kit, &mut dice).await;
    let world = World::read(&kit).await;
    let ids: Vec<String> = world.entities.keys().cloned().collect();
    let things: Vec<String> = world.things(&json!({"find": {"where": []}})).into_iter().collect();
    let mut asker = Asker { dice, ids: &ids, things: &things, open: false };

    let mut tx = run::begin(&kit.db).await.unwrap();
    let (mut some, mut all) = (0, 0);
    for n in 0..300 {
        let set = asker.set(3);
        let expected = world.members(&set);
        let found = members(&mut tx, &set).await;
        assert_eq!(found, expected, "seed {seed}, search {n}: {set}");
        all += 1;
        some += usize::from(!found.is_empty());

        if n % 10 != 0 {
            continue;
        }
        // Each count's own test finds as many as it counted.
        let by = json!([
            {"by": {"field": "type"}}, {"by": {"field": "case"}}, {"by": {"field": "source"}},
            {"by": {"field": "mark"}}, {"by": {"field": "prop"}}, {"by": {"field": "first_seen"}, "per": "day"},
            {"by": {"prop": "name"}}, {"by": {"prop": "birthDate"}, "per": "month"}, {"by": {"prop": "owner"}},
            {"by": {"prop": "notes"}},
        ]);
        let by: Vec<Count> = serde_json::from_value(by).unwrap();
        let read = serde_json::from_value(set.clone()).unwrap();
        let asked = Asked::new(&mut tx, &read, &[], None).await.unwrap();
        let counts = run::counts(&mut tx, &asked, &by, 200).await.unwrap();
        assert_eq!(usize::try_from(counts.total).unwrap(), expected.len());
        for bucket in counts.counts.iter().flat_map(|counted| &counted.buckets) {
            let test = serde_json::to_value(&bucket.test).unwrap();
            let kept = expected.iter().filter(|id| world.passes(&test, id)).count();
            assert_eq!(usize::try_from(bucket.n).unwrap(), kept, "seed {seed}, {set}: {bucket:?}");
        }

        // Its pages, end to end.
        let view = json!({"sort": [{"by": {"prop": "birthDate"}, "desc": n % 20 == 0}, {"by": {"field": "caption"}}]});
        let view: View = serde_json::from_value(view).unwrap();
        let (mut paged, mut cursor) = (Vec::new(), None);
        loop {
            let page = run::page(&mut tx, &asked, &view, 7, cursor.as_deref()).await.unwrap();
            paged.extend(page.items.into_iter().map(|item| item.id));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(paged.len(), expected.len(), "{set}");
        assert_eq!(paged.into_iter().collect::<BTreeSet<_>>(), expected, "{set}");
    }
    // Searches that find nothing prove little.
    assert!(some * 3 > all, "only {some} of {all} found anything");
}

#[tokio::test]
async fn graph012_random_chains_are_those_a_second_implementation_finds() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = Kit::new(db.runtime());
    let seed = std::env::var("HEIMDALL_EXPLORE_SEED").map_or(20_261_222, |seed| seed.parse().unwrap());
    let mut dice = Dice(seed);
    grown(&kit, &mut dice).await;
    let world = World::read(&kit).await;
    let ids: Vec<String> = world.entities.keys().cloned().collect();
    let things: Vec<String> = world.things(&json!({"find": {"where": []}})).into_iter().collect();
    let mut asker = Asker { dice, ids: &ids, things: &things, open: false };

    let mut tx = run::begin(&kit.db).await.unwrap();
    // How many questions had an answer of each length, one across cases, and a hub to go round.
    let (mut lengths, mut across, mut hubs) = ([0; 6], 0, 0);
    for n in 0..250 {
        let asked = asker.chains();
        let at = format!("seed {seed}, question {n}: {asked}");
        let query: Chains = serde_json::from_value(asked.clone()).unwrap();
        assert_eq!(serde_json::from_value::<Chains>(serde_json::to_value(&query).unwrap()).unwrap(), query);
        let found =
            chains::chains(&mut tx, &query, &[], None).await.unwrap_or_else(|e| panic!("{at}: {e:?}"));

        let number = |name: &str, or: u64| usize::try_from(asked[name].as_u64().unwrap_or(or)).unwrap();
        let most = number("max_links", 5);
        let all = world.chains(&asked, most);
        let shortest = all.first().map(|(length, _)| *length);
        let most = shortest.map_or(most, |shortest| most.min(shortest + number("longer", 0)));
        let expected: BTreeSet<_> = all.into_iter().filter(|(length, _)| *length <= most).collect();
        assert_eq!((found.total, found.more), (expected.len(), false), "{at}");
        assert_eq!((found.searched, found.stopped), (most, None), "{at}");
        let listed: Vec<(usize, Vec<String>)> = found
            .chains
            .iter()
            .map(|chain| (chain.links.len(), chain.things.iter().map(|thing| thing.id.clone()).collect()))
            .collect();
        assert!(listed.is_sorted_by_key(|(length, _)| *length), "{at}");
        assert_eq!(listed.len(), expected.len().min(100), "{at}");
        let distinct: BTreeSet<_> = listed.iter().cloned().collect();
        assert_eq!(distinct.len(), listed.len(), "{at}");
        assert!(distinct.is_subset(&expected), "{at}");
        // Of a length that isn't listed whole, the shorter ones are.
        let last = listed.last().map_or(0, |(length, _)| *length);
        assert!(expected.iter().all(|chain| chain.0 >= last || distinct.contains(chain)), "{at}");

        let from = world.things(&asked["from"]);
        let to = asked.get("to").map(|to| world.things(to));
        assert_eq!((found.from, found.to), (from.len(), to.as_ref().unwrap_or(&from).len()), "{at}");
        assert_eq!(found.both, to.map_or(0, |to| to.intersection(&from).count()), "{at}");

        // Each link of each chain, with nothing left out.
        let mut links: BTreeMap<(&str, &str), BTreeSet<Named>> = BTreeMap::new();
        for (a, b, name) in world.links(&asked) {
            links.entry((a.min(b), a.max(b))).or_default().insert(name);
        }
        for chain in &found.chains {
            for (two, given) in chain.things.windows(2).zip(&chain.links) {
                let (a, b) = (two[0].id.as_str(), two[1].id.as_str());
                let expected = &links[&(a.min(b), a.max(b))];
                let count = |kind: &str| expected.iter().filter(|(k, _)| *k == kind).count();
                let named: BTreeSet<(&str, &str)> = given
                    .iter()
                    .map(|link| match link.kind.name() {
                        "relation" => ("relation", link.relation.as_deref().unwrap()),
                        "property" => ("property", link.name.as_str()),
                        kind => (kind, link.label.as_str()),
                    })
                    .collect();
                for (kind, name) in expected.iter().filter(|(kind, _)| *kind != "value") {
                    assert!(named.contains(&(*kind, name.as_str())), "{at}: {kind} {name} in {given:?}");
                }
                for kind in ["relation", "value", "same"] {
                    let given = given.iter().filter(|link| link.kind.name() == kind).count();
                    assert_eq!(given, count(kind), "{at}: {kind}");
                }
                for link in given {
                    assert_eq!(link.seen.is_none(), link.kind.name() == "same", "{at}: {link:?}");
                    assert_eq!(link.sources.is_empty(), link.kind.name() == "same", "{at}: {link:?}");
                }
            }
        }

        // What it went round is a hub, and is counted right.
        let held = world.held(&asked);
        for named in &found.hubs {
            let (given, n) = match named {
                Hub::Thing(thing, n) => (*n, world.degree(&asked, &thing.id)),
                Hub::Value { case_id, kind, n, .. } => {
                    let of = held.iter().filter(|(key, _)| (key.0, key.1) == (case_id, kind));
                    let sizes: BTreeSet<usize> = of.map(|(_, holders)| holders.len()).collect();
                    let n = *n;
                    assert!(sizes.contains(&usize::try_from(n).unwrap()), "{at}: {named:?}");
                    (n, usize::try_from(n).unwrap())
                }
            };
            assert_eq!(usize::try_from(given).unwrap(), n, "{at}: {named:?}");
            assert!(n > hub(&asked), "{at}: {named:?}");
        }
        assert_eq!(found.hubs.len(), found.hubs_total.min(chains::MAX_NAMED), "{at}");

        lengths[shortest.unwrap_or(0)] += 1;
        across += usize::from(
            found
                .chains
                .iter()
                .any(|chain| chain.links.iter().flatten().any(|link| link.kind.name() == "same")),
        );
        hubs += usize::from(!found.hubs.is_empty());
    }
    // Questions without an answer prove little.
    let long: usize = lengths[3..].iter().sum();
    assert!(long > 1 && lengths[0] < 200, "questions by the length of the shortest chain: {lengths:?}");
    assert!(across > 3 && hubs > 10, "{across} across cases, {hubs} with hubs");
}

#[tokio::test]
async fn graph012_random_starts_and_rankings_agree_with_a_second_implementation() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = Kit::new(db.runtime());
    let seed = std::env::var("HEIMDALL_EXPLORE_SEED").map_or(20_261_222, |seed| seed.parse().unwrap());
    let mut dice = Dice(seed);
    grown(&kit, &mut dice).await;
    let world = World::read(&kit).await;
    let ids: Vec<String> = world.entities.keys().cloned().collect();
    let things: Vec<String> = world.things(&json!({"find": {"where": []}})).into_iter().collect();
    let mut asker = Asker { dice, ids: &ids, things: &things, open: true };

    let mut tx = run::begin(&kit.db).await.unwrap();
    let (mut ran, mut some) = (0, 0);
    while ran < 100 {
        asker.open = true;
        let set = asker.set(3);
        if !set.to_string().contains("start\":{}") {
            continue;
        }
        asker.open = false;
        let from = asker.end();
        let expected = world.members(&filled(&set, &from));
        let run = json!({"run": {"set": set, "from": from}});
        assert_eq!(members(&mut tx, &run).await, expected, "seed {seed}: {run}");
        ran += 1;
        some += usize::from(!expected.is_empty());
    }
    assert!(some * 5 > ran, "only {some} of {ran} found anything");

    for n in 0..100 {
        let mut asked = asker.link(1);
        asked.as_object_mut().unwrap().retain(|key, _| ["to", "by", "direction"].contains(&key.as_str()));
        asked["set"] = asker.set(1);
        let query: Connected = serde_json::from_value(asked.clone()).unwrap();
        let found = connected::connected(&mut tx, &query, 10_000, &[], None).await.unwrap();
        let set = world.members(&asked["set"]);
        let to = asked.get("to").map(|to| world.members(to));
        let mut expected: Vec<(String, usize, usize, BTreeMap<String, usize>)> = Vec::new();
        for id in &set {
            let (mut things, mut ways) = (BTreeSet::new(), BTreeMap::new());
            for edge in world.edges.iter().filter(|edge| edge.source_id != edge.target_id && by(&asked, edge))
            {
                for (near, far, way) in
                    [(&edge.source_id, &edge.target_id, "out"), (&edge.target_id, &edge.source_id, "in")]
                {
                    let direction = asked["direction"].as_str().unwrap_or("either");
                    if near == id
                        && (direction == "either" || direction == way || !edge.directed)
                        && to.as_ref().is_none_or(|to| to.contains(far))
                        && world.live(far).next().is_some()
                        && !world.is_link(far)
                    {
                        things.insert(far);
                        *ways.entry(edge.prop.clone().unwrap_or(edge.schema.clone())).or_default() += 1;
                    }
                }
            }
            if !things.is_empty() {
                expected.push((id.clone(), things.len(), ways.values().sum(), ways));
            }
        }
        expected.sort_by(|a, b| (b.1, b.2, &a.0).cmp(&(a.1, a.2, &b.0)));
        let count = |n: i64| usize::try_from(n).unwrap();
        assert_eq!((count(found.total), count(found.linked)), (set.len(), expected.len()), "{n}: {asked}");
        let found: Vec<_> = found
            .items
            .into_iter()
            .map(|item| {
                let ways = item.by.into_iter().map(|way| (way.name, count(way.links))).collect();
                (item.id, count(item.things), count(item.links), ways)
            })
            .collect();
        assert_eq!(found, expected, "seed {seed}, {n}: {asked}");
    }
}
