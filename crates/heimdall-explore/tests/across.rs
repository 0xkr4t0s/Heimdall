//! GRAPH-013 on a real database, through the routes: one thing across cases, what the operator says
//! about it, and the graph as it was. Skipped without the test Postgres (docs/08 §8).
//!
//! `graph013_a_past_date_shows_what_was_shown_then` holds the past to the present: it asks at many
//! moments of a random history, and asks for those moments again at the end.
//! `HEIMDALL_EXPLORE_SEED` tries another history.
#![allow(clippy::unwrap_used)]

mod kit;

use std::collections::{BTreeMap, BTreeSet};

use heimdall_explore::across::{SINGLE, across};
use heimdall_explore::same;
use heimdall_ftm::{Props, model};
use heimdall_graph::crosscase::{self, cross_case_matches};
use heimdall_graph::service::{Source, WriteOptions, retract_statement, write_entity};
use heimdall_graph::{proposals, resolution};
use heimdall_store::testing::TestDatabase;
use kit::{Kit, model_says, tool};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

async fn kit(db: &TestDatabase) -> Kit {
    let kit = Kit::new(db.runtime());
    kit.case("c1", "Port Verra").await;
    kit.case("c2", "Rooftop video").await;
    kit.case("c3", "Old quay").await;
    kit
}

async fn get(kit: &Kit, id: &str) -> Value {
    let (status, answer) = kit.call("GET", &format!("/api/entities/{id}/across"), None).await;
    assert_eq!(status, 200, "{answer}");
    answer
}

async fn get_at(kit: &Kit, id: &str, at: &str) -> Value {
    let uri = format!("/api/entities/{id}/across?at={at}");
    let (status, answer) = kit.call("GET", &uri, None).await;
    assert_eq!(status, 200, "{answer}");
    answer
}

/// The database's clock, to the microsecond; nothing written before shares it.
async fn moment(kit: &Kit) -> String {
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    let at = sqlx::query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')",
    )
    .fetch_one(kit.db.pool())
    .await
    .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    at
}

async fn say_same(kit: &Kit, a: &str, b: &str, same: bool) -> String {
    let body = json!({"a": a, "b": b, "same": same});
    let (status, answer) = kit.call("POST", "/api/same-as", Some(&body)).await;
    assert!(status == 201 || status == 200, "{answer}");
    answer["id"].as_str().unwrap().to_owned()
}

fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect()
}

fn sorted(mut list: Vec<&str>) -> Vec<&str> {
    list.sort_unstable();
    list
}

/// `property → values`, in their order.
fn values(answer: &Value) -> BTreeMap<&str, Vec<&str>> {
    let properties = answer["properties"].as_array().unwrap();
    properties
        .iter()
        .map(|p| {
            let said = p["values"].as_array().unwrap().iter().map(|v| v["value"].as_str().unwrap());
            (p["name"].as_str().unwrap(), said.collect())
        })
        .collect()
}

fn property<'a>(answer: &'a Value, name: &str) -> &'a Value {
    answer["properties"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()
}

#[test]
fn graph013_properties_with_one_true_value_are_in_the_model() {
    for name in SINGLE {
        let held = model().schemata().any(|schema| schema.get(name).is_some());
        assert!(held, "{name}");
    }
}

#[tokio::test]
async fn graph013_each_value_says_which_case_and_source_and_what_disagrees() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let sha = "a".repeat(64);
    kit.evidence(&sha, "c1").await;
    let register = Source { evidence_sha256: Some(sha.clone()), ..tool("ti_register") };
    let mail = "anna@mail.example";
    let one = json!({"name": "Anna Lind", "email": mail, "birthDate": "1980", "gender": "female"});
    let anna = kit.say(None, "c1", "Person", one, &register).await;
    let two =
        json!({"name": ["Anna Lind", "A. Lind"], "email": mail, "birthDate": "1980-05-17", "gender": "male"});
    let other = kit.put("c2", "Person", two).await;
    kit.put("c2", "Person", json!({"name": "Anna Lind"})).await;
    let account = kit.put("c2", "UserAccount", json!({"username": "alind", "owner": other})).await;
    let quay = kit.put("c1", "Company", json!({"name": "Quay Ltd"})).await;
    let owns = json!({"owner": anna, "asset": quay});
    let owns = kit.say(None, "c1", "Ownership", owns, &register).await;
    kit.sql(
        "INSERT INTO core.note (id, case_id, entity_id, body_md) VALUES ('n1', 'c2', $1, 'Same scar')",
        &[&other],
    )
    .await;

    let page = get(&kit, &anna).await;
    assert_eq!((&page["known"], &page["at"], &page["changes"]), (&json!(true), &Value::Null, &Value::Null));
    assert_eq!(ids(&page["entities"]), [&anna, &other]);
    assert_eq!(page["entities"][1]["case"], json!({"id": "c2", "title": "Rooftop video"}));
    assert_eq!(page["links"].as_array().unwrap().len(), 1);
    assert_eq!(page["links"][0]["why"], "email");
    // One value said in both cases is there once, with both.
    let name = property(&page, "name");
    assert_eq!(
        (&name["label"], &name["total"], &name["disagree"]),
        (&json!("Name"), &json!(2), &json!(false))
    );
    let said = &name["values"][0]["said"];
    assert_eq!((&said[0]["case_id"], &said[0]["source"]), (&json!("c1"), &json!("ti_register")));
    assert_eq!(said[0]["evidence_sha256"], json!(sha));
    assert_eq!((&said[1]["case_id"], &said[1]["entity_id"]), (&json!("c2"), &json!(other)));
    // A year and a day in it agree; two genders don't.
    assert_eq!(property(&page, "birthDate")["disagree"], json!(false));
    assert_eq!(property(&page, "gender")["disagree"], json!(true));
    let linked = page["linked"].as_array().unwrap();
    assert_eq!(linked.len(), 2);
    let ownership = linked.iter().find(|l| l["schema"] == "Ownership").unwrap();
    assert_eq!((&ownership["relation"]["id"], &ownership["target"]["id"]), (&json!(owns), &json!(quay)));
    assert_eq!((&ownership["sources"], &ownership["evidence"]), (&json!(["ti_register"]), &json!([sha])));
    let owner = linked.iter().find(|l| l["prop"] == "owner").unwrap();
    assert_eq!((&owner["source"]["id"], &owner["relation"]), (&json!(account), &Value::Null));
    assert_eq!(
        (&page["notes"][0]["body_md"], &page["notes"][0]["case_id"]),
        (&json!("Same scar"), &json!("c2"))
    );
    // Asked from the other side it is the same thing.
    let back = get(&kit, &other).await;
    assert_eq!((&back["entity"]["id"], &back["properties"]), (&json!(other), &page["properties"]));

    let more = json!({"birthDate": "1981"});
    kit.say(Some(&other), "c2", "Person", more, &tool("ti_test")).await;
    assert_eq!(property(&get(&kit, &anna).await, "birthDate")["disagree"], json!(true));

    assert_eq!(kit.call("GET", "/api/entities/hd-none/across", None).await.0, 404);
    for wrong in ["soon", "2999-01-01"] {
        assert_eq!(kit.call("GET", &format!("/api/entities/{anna}/across?at={wrong}"), None).await.0, 422);
    }
}

#[tokio::test]
async fn graph013_the_operators_word_goes_before_the_rules_and_never_merges() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let mail = |name: &str| json!({"name": name, "email": "team@mail.example"});
    let a = kit.put("c1", "Person", mail("Anna")).await;
    let b = kit.put("c2", "Person", mail("Anja")).await;
    let c = kit.put("c3", "Person", json!({"name": "Anna L."})).await;
    let quay = kit.put("c3", "Company", json!({"name": "Quay Ltd"})).await;
    assert_eq!(ids(&get(&kit, &a).await["entities"]), [&a, &b]);

    let no = say_same(&kit, &a, &b, false).await;
    let page = get(&kit, &a).await;
    assert_eq!(ids(&page["entities"]), [&a]);
    assert_eq!((&page["words"][0]["id"], &page["words"][0]["same"]), (&json!(no), &json!(false)));
    let mut tx = db.runtime().begin().await.unwrap();
    assert_eq!(cross_case_matches(&mut tx, "c1", None, 10).await.unwrap().items, []);
    drop(tx);

    // Said to be the same without a rule that says so, and by way of another.
    say_same(&kit, &c, &b, true).await;
    let page = get(&kit, &c).await;
    assert_eq!(ids(&page["entities"]), [&b, &c]);
    assert_eq!(page["links"][0]["why"], "stated");
    let mut tx = db.runtime().begin().await.unwrap();
    let found = cross_case_matches(&mut tx, "c3", None, 10).await.unwrap();
    assert_eq!((found.items[0].other.id.as_str(), found.items[0].reason), (b.as_str(), crosscase::STATED));
    drop(tx);
    // Someone it isn't doesn't come in by a detour; asked in the middle, the two show as a contradiction.
    say_same(&kit, &c, &a, true).await;
    assert_eq!(sorted(ids(&get(&kit, &a).await["entities"])), sorted(vec![&a, &c]));
    let middle = get(&kit, &c).await;
    assert_eq!(middle["entities"].as_array().unwrap().len(), 3);
    let against = middle["words"].as_array().unwrap().iter().filter(|w| w["contradicted"] == true);
    assert_eq!(against.map(|w| w["id"].as_str().unwrap()).collect::<Vec<_>>(), [&no]);

    // The same word again changes nothing; another takes its place; taken back, the rules decide.
    assert_eq!(say_same(&kit, &b, &a, false).await, no);
    let yes = say_same(&kit, &a, &b, true).await;
    assert_eq!(kit.call("DELETE", &format!("/api/same-as/{no}"), None).await.0, 404);
    assert_eq!(kit.call("DELETE", &format!("/api/same-as/{yes}"), None).await.0, 204);
    let page = get(&kit, &a).await;
    let link = page["links"].as_array().unwrap().iter().find(|l| l["why"] == "email").unwrap();
    assert_eq!(sorted(vec![link["a"].as_str().unwrap(), link["b"].as_str().unwrap()]), sorted(vec![&a, &b]));

    // Nothing was merged, and each case's log has each word.
    let merged: i64 = sqlx::query_scalar("SELECT count(*) FROM graph.entity WHERE merged_into IS NOT NULL")
        .fetch_one(kit.db.pool())
        .await
        .unwrap();
    assert_eq!(merged, 0);
    let logged: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM core.audit_log WHERE case_id = 'c1' AND action LIKE '%same_as%' ORDER BY id",
    )
    .fetch_all(kit.db.pool())
    .await
    .unwrap();
    assert_eq!(logged, ["entity.not_same_as", "entity.same_as", "entity.same_as", "entity.same_as_withdraw"]);
    // A case's log leaves with its export, so it doesn't name what is in another case.
    let telling: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.audit_log WHERE action LIKE '%same_as%' \
         AND (strpos(details::text, $1) > 0 OR strpos(details::text, $2) > 0)",
    )
    .bind(&a)
    .bind(&b)
    .fetch_one(kit.db.pool())
    .await
    .unwrap();
    assert_eq!(telling, 0);

    let twin = kit.put("c1", "Person", json!({"name": "Twin"})).await;
    let guess = kit.say(None, "c2", "Person", json!({"name": "Guess"}), &model_says("proposed")).await;
    for (x, y, status) in [(&a, &twin, 422), (&a, &quay, 422), (&a, &guess, 422), (&a, &a, 422)] {
        let body = json!({"a": x, "b": y, "same": true});
        assert_eq!(kit.call("POST", "/api/same-as", Some(&body)).await.0, status, "{body}");
    }
    let body = json!({"a": a, "b": "hd-none", "same": true});
    assert_eq!(kit.call("POST", "/api/same-as", Some(&body)).await.0, 404);
    // Saying that a person isn't a company is fine.
    say_same(&kit, &a, &quay, false).await;
}

#[tokio::test]
async fn graph013_a_scope_hides_other_cases_and_what_was_said_about_them() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let mail = |name: &str| json!({"name": name, "email": "a@mail.example"});
    let a = kit.put("c1", "Person", mail("Anna")).await;
    let b = kit.put("c2", "Person", mail("Anna")).await;
    let c = kit.put("c3", "Person", mail("Anna")).await;
    say_same(&kit, &a, &c, true).await;
    let mut tx = kit.db.begin().await.unwrap();
    let scope = Some(vec!["c1".to_owned(), "c2".to_owned()]);
    let page = across(&mut tx, &a, &scope, None).await.unwrap();
    let seen: BTreeSet<&str> = page.entities.iter().map(|part| part.entity.id.as_str()).collect();
    assert_eq!(seen, BTreeSet::from([a.as_str(), b.as_str()]));
    assert_eq!(page.words, []);
    assert!(across(&mut tx, &c, &scope, None).await.is_err());
}

#[tokio::test]
async fn graph013_looking_back_shows_the_graph_as_it_was_and_what_changed() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let before = moment(&kit).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna", "email": "a@mail.example"})).await;
    let run = "r1";
    kit.sql("INSERT INTO jobs.job (id, case_id, recipe, input, status) VALUES ('j1', 'c1', 'x', '{}', 'succeeded')", &[])
        .await;
    kit.sql(
        "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue, status, egress_route)
         VALUES ($1, 'j1', 'ai_extract', '1', 'x', '{}', 'default', 'succeeded', 'direct')",
        &[run],
    )
    .await;
    let guess = Source { run_id: Some(run.to_owned()), ..model_says("proposed") };
    kit.say(Some(&anna), "c1", "Person", json!({"nationality": "ru"}), &guess).await;
    let proposed = moment(&kit).await;
    let mut tx = kit.db.begin().await.unwrap();
    proposals::accept(&mut tx, &proposals::proposal_id(run, &anna), None, &[], "operator").await.unwrap();
    tx.commit().await.unwrap();
    let accepted = moment(&kit).await;
    let twin = kit.put("c1", "Person", json!({"name": "Anna Lind", "alias": "Annie"})).await;
    let quay = kit.put("c1", "Company", json!({"name": "Quay Ltd"})).await;
    let owns = kit.put("c1", "Ownership", json!({"owner": twin, "asset": quay})).await;
    let apart = moment(&kit).await;
    let merge = kit.merge(&anna, &twin).await;
    let other = kit.put("c2", "Person", json!({"name": "Anja", "email": "a@mail.example"})).await;
    let one = moment(&kit).await;
    kit.undo(&merge).await;
    let mut tx = kit.db.begin().await.unwrap();
    let email: i64 =
        sqlx::query_scalar("SELECT id FROM graph.statement WHERE entity_id = $1 AND prop = 'email'")
            .bind(&other)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    retract_statement(&mut tx, email, "operator", None).await.unwrap();
    tx.commit().await.unwrap();

    // A model's word counts from when it was accepted, not from when it was said (AI-001).
    let page = get_at(&kit, &anna, &before).await;
    assert_eq!(
        (&page["known"], &page["entity"], &page["entities"]),
        (&json!(false), &Value::Null, &json!([]))
    );
    assert_eq!(page["changes"]["joined"][0]["id"], json!(anna));
    assert!(!values(&get_at(&kit, &anna, &proposed).await).contains_key("nationality"));
    assert_eq!(values(&get_at(&kit, &anna, &accepted).await)["nationality"], ["ru"]);
    assert_eq!(values(&get_at(&kit, &anna, &apart).await)["name"], ["Anna"]);

    // Merged then, and one with the person of the other case; both undone since.
    let page = get_at(&kit, &twin, &one).await;
    assert_eq!((&page["entity"]["id"], &page["entity"]["caption"]), (&json!(anna), &json!("Anna")));
    assert_eq!(page["entities"][0]["merged"], json!([twin]));
    assert_eq!(ids(&page["entities"]), [&anna, &other]);
    assert_eq!(values(&page)["name"], ["Anna", "Anna Lind", "Anja"]);
    assert_eq!(page["linked"][0]["source"]["id"], json!(anna));
    let changes = &page["changes"];
    assert_eq!(sorted(ids(&changes["left"])), sorted(vec![&anna, &other]));
    // Asked for the one that is on its own again: what it said itself didn't change, and its link is
    // still its link.
    assert_eq!((&changes["linked"], &changes["unlinked"]), (&json!([]), &json!([])));

    let page = get_at(&kit, &anna, &one).await;
    let changes = &page["changes"];
    assert_eq!(sorted(ids(&changes["left"])), sorted(vec![&twin, &other]));
    assert_eq!(changes["unlinked"][0]["relation"]["id"], json!(owns));
    let went = changes["values"].as_array().unwrap().iter().find(|v| v["property"] == "email").unwrap();
    // The value is still there, said in one case fewer; when it was taken back is known.
    assert_eq!((&went["was"], &went["is"], &went["came"]), (&json!(true), &json!(true), &json!([])));
    assert_eq!(went["went"][0]["case_id"], "c2");
    assert!(went["went"][0]["retracted_at"].is_string());

    // A day stands for its end, and today for now.
    let today = &moment(&kit).await[..10];
    assert_eq!(get_at(&kit, &anna, today).await["properties"], get(&kit, &anna).await["properties"]);
}

#[tokio::test]
async fn graph013_a_note_edited_since_says_so() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let add = "INSERT INTO core.note (id, case_id, entity_id, body_md, created_at, updated_at)
               VALUES ($1, 'c1', $2, 'x', clock_timestamp(), clock_timestamp())";
    kit.sql(add, &["n1", &anna]).await;
    kit.sql(add, &["n2", &anna]).await;
    let then = moment(&kit).await;
    kit.sql("UPDATE core.note SET body_md = 'y', updated_at = clock_timestamp() WHERE id = 'n1'", &[]).await;
    kit.sql(add, &["n3", &anna]).await;
    let page = get_at(&kit, &anna, &then).await;
    let notes = page["notes"].as_array().unwrap();
    let edited: Vec<_> =
        notes.iter().map(|n| (n["id"].as_str().unwrap(), n["edited_since"] == true)).collect();
    assert_eq!(edited, [("n2", false), ("n1", true)]);
    assert_eq!(ids(&page["changes"]["notes"]), ["n3", "n1"]);
}

// --- a random history -----------------------------------------------------------------------------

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

    fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.roll(of.len())]
    }
}

const CASES: [&str; 3] = ["c1", "c2", "c3"];
const NAMES: [&str; 5] = ["Anna Lind", "ANNA  lind", "Boris", "Zoë", "Quay"];
const MAILS: [&str; 4] = ["a@x.example", "A@x.example", "b@x.example", "c@x.example"];
const NUMBERS: [&str; 3] = ["00445790", "445 791", "00445792"];

/// Says something as a run does: with a look for others like it (GRAPH-003).
async fn tell(kit: &Kit, into: Option<&str>, case: &str, schema: &str, props: Value, by: &Source) -> String {
    let mut wanted = Props::new();
    for (name, value) in props.as_object().unwrap() {
        wanted.set_json(name.clone(), value);
    }
    let opts = WriteOptions { entity_id: into.map(str::to_owned), ..WriteOptions::default() };
    let mut tx = kit.db.begin().await.unwrap();
    let id = write_entity(&mut tx, case, schema, &wanted, by, opts).await.unwrap().entity.id;
    tx.commit().await.unwrap();
    id
}

/// One change to the graph, as the operator, a tool or a model makes it.
async fn change(
    kit: &Kit,
    dice: &mut Dice,
    things: &mut Vec<(String, &'static str, &'static str)>,
    n: usize,
) {
    let case = *dice.pick(&CASES);
    let by = match dice.roll(4) {
        0 => Source::operator(),
        1 => model_says("proposed"),
        _ => tool("ti_a"),
    };
    let by = if by.ai_status.is_some() { Source { run_id: Some(format!("run-{case}")), ..by } } else { by };
    let here: Vec<_> = things.iter().filter(|(_, c, _)| *c == case).cloned().collect();
    match dice.roll(12) {
        0..=3 => {
            let schema = *dice.pick(&["Person", "Person", "Company", "UserAccount", "LegalEntity"]);
            let mut props = json!({});
            if schema == "UserAccount" {
                props["service"] = json!("Example");
                props["username"] = json!(dice.pick(&["anna", "@Anna", "boris"]));
                if let Some((owner, ..)) = here.iter().find(|(_, _, s)| *s == "Person") {
                    props["owner"] = json!(owner);
                }
            } else {
                props["name"] = json!(dice.pick(&NAMES));
                if dice.roll(2) == 0 {
                    props["email"] = json!(dice.pick(&MAILS));
                }
                if schema != "Person" && dice.roll(2) == 0 {
                    props["jurisdiction"] = json!("gb");
                    props["registrationNumber"] = json!(dice.pick(&NUMBERS));
                }
            }
            // A model that has nothing new to say is refused.
            props["alias"] = json!(format!("name {n}"));
            let id = tell(kit, None, case, schema, props, &by).await;
            if !things.iter().any(|(known, ..)| *known == id) {
                things.push((id, case, schema));
            }
        }
        4 | 5 => {
            let Some((id, _, schema)) = here.get(dice.roll(here.len().max(1))) else { return };
            let props = match *schema {
                "UserAccount" => json!({"alias": format!("alias {n}")}),
                _ => json!({"email": dice.pick(&MAILS), "alias": format!("alias {n}")}),
            };
            tell(kit, Some(id), case, schema, props, &by).await;
        }
        6 => {
            let own: Vec<_> = here.iter().filter(|(_, _, s)| *s != "UserAccount").collect();
            let firms: Vec<_> = here.iter().filter(|(_, _, s)| *s == "Company").collect();
            if own.is_empty() || firms.is_empty() {
                return;
            }
            let props = json!({"owner": dice.pick(&own).0, "asset": dice.pick(&firms).0});
            tell(kit, None, case, "Ownership", props, &by).await;
        }
        7 => {
            let live: Vec<i64> = sqlx::query_scalar(
                "SELECT id FROM graph.statement WHERE retracted_at IS NULL AND ai_status IS NULL ORDER BY id",
            )
            .fetch_all(kit.db.pool())
            .await
            .unwrap();
            if live.is_empty() {
                return;
            }
            let mut tx = kit.db.begin().await.unwrap();
            retract_statement(&mut tx, *dice.pick(&live), "operator", None).await.unwrap();
            tx.commit().await.unwrap();
        }
        8 => {
            let mut tx = kit.db.begin().await.unwrap();
            let open = proposals::list_proposals(&mut tx, case, 100).await.unwrap();
            let done = if open.is_empty() {
                false
            } else {
                let id = dice.pick(&open).id.clone();
                match dice.roll(3) {
                    0 => proposals::reject(&mut tx, &id, "operator").await.is_ok(),
                    _ => proposals::accept(&mut tx, &id, None, &[], "operator").await.is_ok(),
                }
            };
            if done {
                tx.commit().await.unwrap();
            }
        }
        9 => {
            if here.len() < 2 {
                return;
            }
            let mut tx = kit.db.begin().await.unwrap();
            let (a, b) = (&dice.pick(&here).0, &dice.pick(&here).0);
            if dice.roll(3) > 0 {
                if resolution::merge(&mut tx, a, b, "operator", "the same", None).await.is_ok() {
                    tx.commit().await.unwrap();
                }
            } else {
                let said: Vec<i64> = sqlx::query_scalar(
                    "SELECT id FROM graph.statement WHERE entity_id = $1 AND retracted_at IS NULL LIMIT 1",
                )
                .bind(a)
                .fetch_all(&mut *tx)
                .await
                .unwrap();
                if let Ok(new) = resolution::split(&mut tx, a, &said, "operator").await {
                    tx.commit().await.unwrap();
                    let schema = here.iter().find(|(id, ..)| id == a).unwrap().2;
                    things.push((new.id, case, schema));
                }
            }
        }
        10 => {
            let standing: Vec<String> =
                sqlx::query_scalar("SELECT id FROM graph.merge_log WHERE undone_at IS NULL ORDER BY ts")
                    .fetch_all(kit.db.pool())
                    .await
                    .unwrap();
            if !standing.is_empty() {
                kit.undo(dice.pick(&standing)).await;
            }
        }
        _ => {
            if things.is_empty() {
                return;
            }
            let mut tx = kit.db.begin().await.unwrap();
            let (a, b) = (&dice.pick(things).0, &dice.pick(things).0);
            if same::state(&mut tx, a, b, dice.roll(3) > 0, "").await.is_ok() {
                tx.commit().await.unwrap();
            }
        }
    }
}

/// An answer without what can't be known of the past, or differs by being asked later.
fn then_and_now(mut page: Value) -> Value {
    page["at"].take();
    page["changes"].take();
    fn clean(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("last_seen");
                map.remove("retracted_at");
                map.remove("confidence");
                map.values_mut().for_each(clean);
            }
            Value::Array(list) => list.iter_mut().for_each(clean),
            _ => {}
        }
    }
    clean(&mut page);
    page
}

#[tokio::test]
async fn graph013_a_past_date_shows_what_was_shown_then() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let seed = std::env::var("HEIMDALL_EXPLORE_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut dice = Dice(seed);
    for case in CASES {
        kit.sql("INSERT INTO jobs.job (id, case_id, recipe, input, status) VALUES ('job-' || $1, $1, 'x', '{}', 'succeeded')", &[case]).await;
        kit.sql(
            "INSERT INTO jobs.adapter_run (id, job_id, adapter, adapter_version, config_hash, input, queue, status, egress_route)
             VALUES ('run-' || $1, 'job-' || $1, 'ai_extract', '1', 'x', '{}', 'default', 'succeeded', 'direct')",
            &[case],
        )
        .await;
    }
    let mut things = Vec::new();
    let mut seen: Vec<(String, String, Value)> = Vec::new();
    for n in 0..240 {
        change(&kit, &mut dice, &mut things, n).await;
        if n % 6 != 5 || things.is_empty() {
            continue;
        }
        let at = moment(&kit).await;
        for _ in 0..4 {
            let id = dice.pick(&things).0.clone();
            seen.push((at.clone(), id.clone(), get(&kit, &id).await));
        }

        // What is one thing now is what the matches of a case say (GRAPH-006), and its roots, links and
        // captions are the graph's own.
        let mut tx = kit.db.begin().await.unwrap();
        let roots: Vec<String> =
            sqlx::query_scalar("SELECT id FROM graph.entity WHERE merged_into IS NULL ORDER BY id")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        let found = same::links(&mut tx, &roots, &None, None).await.unwrap();
        let mut matches = BTreeSet::new();
        for case in CASES {
            for m in cross_case_matches(&mut tx, case, None, 10_000).await.unwrap().items {
                matches.insert((m.entity.id, m.other.id, m.reason));
            }
        }
        let links: BTreeSet<_> = found
            .links
            .into_iter()
            .map(|link| {
                let why = match link.why {
                    same::Why::Stated => crosscase::STATED,
                    same::Why::Identifier => crosscase::STRONG,
                    same::Why::Email => crosscase::EMAIL,
                };
                (link.a, link.b, why)
            })
            .collect();
        assert_eq!(links, matches, "after change {n}");
        for (_, _, page) in &seen[seen.len() - 4..] {
            if page["known"] != true {
                continue;
            }
            let parts: Vec<String> = ids(&page["entities"]).into_iter().map(str::to_owned).collect();
            let edges: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT source_id, target_id, rel_entity_id, prop FROM graph.edge
                 WHERE (source_id = ANY($1) OR target_id = ANY($1)) AND source_id <> target_id",
            )
            .bind(&parts)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            let text = |v: &Value| v.as_str().map(str::to_owned);
            let shown = page["linked"].as_array().unwrap().iter().map(|l| {
                let id = |end: &str| text(&l[end]["id"]);
                (id("source").unwrap(), id("target").unwrap(), id("relation"), text(&l["prop"]))
            });
            assert_eq!(shown.collect::<BTreeSet<_>>(), edges.into_iter().collect(), "after change {n}");
            for part in page["entities"].as_array().unwrap() {
                let (schema, caption, into): (String, String, Option<String>) =
                    sqlx::query_as("SELECT schema, caption, merged_into FROM graph.entity WHERE id = $1")
                        .bind(part["id"].as_str().unwrap())
                        .fetch_one(&mut *tx)
                        .await
                        .unwrap();
                assert_eq!(
                    (&part["schema"], &part["caption"], into),
                    (&json!(schema), &json!(caption), None)
                );
            }
        }
    }

    let mut one = 0;
    for (at, id, then) in seen {
        let again = get_at(&kit, &id, &at).await;
        let changes = again["changes"].clone();
        assert_eq!(then_and_now(again), then_and_now(then.clone()), "{id} at {at}");
        one += usize::from(then["entities"].as_array().unwrap().len() > 1);
        // The changes lead from then to now: by what is said, and by who is part of it.
        let now = get(&kit, &id).await;
        let said = |page: &Value| -> BTreeSet<i64> {
            let values =
                page["properties"].as_array().unwrap().iter().flat_map(|p| p["values"].as_array().unwrap());
            values.flat_map(|v| v["said"].as_array().unwrap()).map(|s| s["id"].as_i64().unwrap()).collect()
        };
        let moved = |side: &str| -> BTreeSet<i64> {
            let values = changes["values"].as_array().unwrap().iter();
            values.flat_map(|v| v[side].as_array().unwrap()).map(|s| s["id"].as_i64().unwrap()).collect()
        };
        let (was, is) = (said(&then), said(&now));
        assert_eq!(moved("went"), was.difference(&is).copied().collect(), "{id} at {at}");
        assert_eq!(moved("came"), is.difference(&was).copied().collect(), "{id} at {at}");
    }
    assert!(one > 20, "too few things were in more than one case: {one}");
}
