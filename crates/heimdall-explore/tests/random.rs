//! GRAPH-011: random searches over a random graph, each compared with a second implementation that
//! reads the tables whole and goes through them entity by entity. It shares only the FollowTheMoney
//! model with the crate. Skipped without the test Postgres (docs/08 §8).
//! `HEIMDALL_EXPLORE_SEED` tries another graph and other searches.
#![allow(clippy::unwrap_used)]

mod kit;

use std::collections::{BTreeMap, BTreeSet};

use heimdall_explore::query::{Count, Set, View};
use heimdall_explore::run::{self, Asked};
use heimdall_ftm::{PropertyType, model, pivot_forms, value_norm};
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
            "SELECT source_id, target_id, rel_entity_id, schema, prop, directed FROM graph.edge",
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
        let mut world = Self { entities, said: BTreeMap::new(), edges, suggested: BTreeSet::new() };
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
                let by = |name: &str| match (name.split_once(':'), &edge.prop) {
                    (Some((schema, prop)), Some(held)) => {
                        prop == held && model().get(&edge.schema).unwrap().is_a(schema)
                    }
                    (None, Some(held)) => name == held,
                    (None, None) => model().get(&edge.schema).unwrap().is_a(name),
                    (Some(_), None) => false,
                };
                let alive = |id: &str| self.live(id).next().is_some();
                let itself = |tests: &Value| {
                    let Some(rel) = &edge.rel_entity_id else { return false };
                    let rel = self.root(rel);
                    alive(rel) && tests.as_array().unwrap().iter().all(|t| self.passes(t, rel))
                };
                if near == id
                    && (direction == "either" || direction == way || !edge.directed)
                    && test.get("by").is_none_or(|names| texts(names).into_iter().any(by))
                    && test.get("to").is_none_or(|to| alive(other) && self.has(to, other))
                    && test.get("link").is_none_or(itself)
                {
                    far.insert(other.as_str());
                }
            }
        }
        far.len() >= usize::try_from(test["at_least"].as_u64().unwrap_or(1)).unwrap()
    }
}

// --- random searches ------------------------------------------------------------------------------

struct Asker<'a> {
    dice: Dice,
    ids: &'a [String],
}

impl Asker<'_> {
    fn set(&mut self, depth: usize) -> Value {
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
    let mut asker = Asker { dice, ids: &ids };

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
