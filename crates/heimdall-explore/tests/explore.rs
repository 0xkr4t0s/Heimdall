//! GRAPH-011 on a real database, through the routes: what each test finds, pages, counts and
//! saved sets. Skipped without the test Postgres (docs/08 §8). `random.rs` compares many more
//! searches with a second implementation.
#![allow(clippy::unwrap_used)]

mod kit;

use heimdall_explore::run::{self, Asked};
use heimdall_graph::imports::{self, Load};
use heimdall_graph::service::{Source, refresh_entity, retract_statement};
use heimdall_graph::stream;
use heimdall_store::testing::TestDatabase;
use kit::{Kit, model_says, tool};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const NONE: [&str; 0] = [];

async fn kit(db: &TestDatabase) -> Kit {
    let kit = Kit::new(db.runtime());
    kit.case("c1", "Port Verra").await;
    kit.case("c2", "Rooftop video").await;
    kit
}

#[tokio::test]
async fn graph011_a_type_covers_its_kinds_and_links_are_left_out() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let quay = kit.put("c1", "Company", json!({"name": "Quay Ltd"})).await;
    kit.put("c2", "Person", json!({"name": "Boris"})).await;
    kit.put("c2", "Vessel", json!({"name": "Selma"})).await;
    kit.put("c1", "Ownership", json!({"owner": anna, "asset": quay, "percentage": "60 %"})).await;

    // Every case at once, unless the search names one.
    assert_eq!(kit.find(json!([])).await, ["Anna", "Boris", "Quay Ltd", "Selma"]);
    assert_eq!(kit.find(json!([{"case": ["c2"]}])).await, ["Boris", "Selma"]);
    let kinds = json!({"type": {"is": ["LegalEntity"]}});
    assert_eq!(kit.find(json!([kinds])).await, ["Anna", "Boris", "Quay Ltd"]);
    assert_eq!(kit.find(json!([kinds, {"case": ["c1"]}])).await, ["Anna", "Quay Ltd"]);
    assert_eq!(kit.find(json!([{"type": {"is": ["LegalEntity"], "exact": true}}])).await, NONE);
    assert_eq!(kit.find(json!([{"not": kinds}])).await, ["Selma"]);
    assert_eq!(kit.find(json!([{"type": {"is": ["Ownership"]}}])).await, NONE);
    let links = json!({"set": {"find": {"of": "links", "where": []}}});
    let found = kit.explore(links).await;
    assert_eq!((&found["total"], &found["items"][0]["schema"]), (&json!(1), &json!("Ownership")));

    assert_eq!(
        kit.wrong_test(json!({"type": {"is": ["person", "Spaceship"]}})).await,
        [
            "set.find.where.0.type.is.0: no type is called person; did you mean Person?",
            "set.find.where.0.type.is.1: no type is called Spaceship",
        ]
    );
    assert_eq!(kit.wrong_test(json!({"case": ["c9"]})).await, ["set: there is no case c9"]);
    let unknown = json!({"set": {"find": {"where": [{"colour": ["red"]}]}}});
    let refused = kit.refused("POST", "/api/explore", unknown).await;
    let kinds = "'type', 'case', 'value', 'linked', 'mark', 'in', 'all', 'any' or 'not'";
    assert_eq!(refused, [format!("set.find.where.0: Input should be {kinds}")]);
}

#[tokio::test]
async fn graph011_a_value_is_compared_as_entities_are_matched() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna =
        json!({"name": "Anna  LIND", "alias": "Lindqvist", "email": "Anna@Mail.example", "country": "ru"});
    kit.put("c1", "Person", anna).await;
    kit.put(
        "c1",
        "Person",
        json!({"name": "Boris", "nationality": "ru", "notes": "Met Anna 100% of the time"}),
    )
    .await;
    kit.put("c1", "Company", json!({"name": "Quay_Ltd", "country": "de"})).await;

    let value = |test: Value| kit.find(json!([{"value": test}]));
    let (anna, boris, quay) = ("Anna LIND", "Boris", "Quay_Ltd");
    assert_eq!(value(json!({"props": ["name"], "is": ["anna lind"]})).await, [anna]);
    assert_eq!(value(json!({"props": ["email"], "is": ["ANNA@mail.example", "x@y.example"]})).await, [anna]);
    // Any property, and any property of a kind; a country by its name.
    assert_eq!(value(json!({"is": ["LINDQVIST"]})).await, [anna]);
    assert_eq!(value(json!({"kinds": ["country"], "is": ["Russia"]})).await, [anna, boris]);
    assert_eq!(value(json!({"props": ["country"], "is": ["Russia"]})).await, [anna]);
    assert_eq!(value(json!({"kinds": ["name"], "contains": "lind"})).await, [anna]);
    assert_eq!(value(json!({"kinds": ["name"], "starts_with": "lind"})).await, [anna]);
    // Long text too, and what LIKE would read as a pattern is only text.
    assert_eq!(value(json!({"contains": "ANNA"})).await, [anna, boris]);
    assert_eq!(value(json!({"contains": "100%"})).await, [boris]);
    assert_eq!(value(json!({"contains": "0%0"})).await, NONE);
    assert_eq!(value(json!({"contains": "quay_l"})).await, [quay]);
    assert_eq!(value(json!({"contains": "qua__l"})).await, NONE);
    // It has a value at all.
    assert_eq!(value(json!({"props": ["email", "nationality"]})).await, [anna, boris]);
    assert_eq!(kit.find(json!([{"not": {"value": {"props": ["email"]}}}])).await, [boris, quay]);

    assert_eq!(
        kit.wrong_test(json!({"value": {"props": ["Email", "ownershipOwner"]}})).await[0],
        "set.find.where.0.value.props.0: no property is called Email; did you mean email?"
    );
    assert_eq!(
        kit.wrong_test(json!({"value": {}})).await,
        [
            "set.find.where.0.value: say something about the value: its property, what it is, who says so or since when"
        ]
    );
    assert_eq!(
        kit.wrong_test(json!({"value": {"contains": "a\u{0}b"}})).await,
        ["set.find.where.0.value.contains: text can't contain a null character"]
    );
}

#[tokio::test]
async fn graph011_dates_count_as_exactly_as_they_are_known_and_numbers_as_numbers() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    for (name, born) in [
        ("Year", "1980"),
        ("Month", "1980-05"),
        ("Day", "1980-05-17"),
        ("Last", "1980-12-31"),
        ("Next", "1981"),
    ] {
        kit.put("c1", "Person", json!({"name": name, "birthDate": born})).await;
    }
    let born = |range: Value| {
        let mut test = range;
        test["props"] = json!(["birthDate"]);
        kit.find(json!([{"value": test}]))
    };
    assert_eq!(born(json!({"from": "1980", "to": "1980"})).await, ["Day", "Last", "Month", "Year"]);
    assert_eq!(born(json!({"from": "1980-05", "to": "1980-05"})).await, ["Day", "Month"]);
    let may = json!({"from": "1980-05", "to": "1980-05", "maybe": true});
    assert_eq!(born(may).await, ["Day", "Month", "Year"]);
    assert_eq!(born(json!({"from": "1980-05-18"})).await, ["Last", "Next"]);
    assert_eq!(born(json!({"to": "1980-05-17"})).await, ["Day"]);
    assert_eq!(born(json!({"to": "1980-05-17", "maybe": true})).await, ["Day", "Month", "Year"]);

    let own = |name: &'static str, share: &'static str| json!({"name": name, "amount": share});
    for (name, amount) in [("A", "9"), ("B", "10.5"), ("C", "1,250,000"), ("D", "-3")] {
        kit.put("c2", "RealEstate", own(name, amount)).await;
    }
    let amount = |range: Value| {
        let mut test = range;
        test["props"] = json!(["amount"]);
        kit.find(json!([{"value": test}]))
    };
    assert_eq!(amount(json!({"from": 9})).await, ["A", "B", "C"]);
    assert_eq!(amount(json!({"from": -5, "to": 10.5})).await, ["A", "B", "D"]);
    assert_eq!(amount(json!({"from": 1.25e6})).await, ["C"]);

    let wrong = |test: Value| kit.wrong_test(json!({"value": test}));
    assert_eq!(
        wrong(json!({"props": ["birthDate"], "from": 1980})).await,
        [
            "set.find.where.0.value.props.0: birthDate doesn't hold numbers; dates are written as text, such as \"2026-12\""
        ]
    );
    assert_eq!(
        wrong(json!({"props": ["birthDate"], "from": "May 1980"})).await,
        ["set.find.where.0.value.from: write a date as 2026, 2026-12, 2026-12-22 or 2026-12-22T07:18:00"]
    );
    assert_eq!(
        wrong(json!({"from": "1981", "to": "1980"})).await,
        ["set.find.where.0.value.to: is before from"]
    );
}

#[tokio::test]
async fn graph011_one_value_test_is_about_one_statement() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let sha = "a".repeat(64);
    kit.evidence(&sha, "c1").await;
    let photo = Source { evidence_sha256: Some(sha.clone()), confidence: 0.8, ..tool("revimg") };
    let anna = kit.say(None, "c1", "Person", json!({"name": "Anna"}), &tool("ti_rdap")).await;
    kit.say(Some(&anna), "c1", "Person", json!({"email": "a@mail.example"}), &photo).await;
    kit.say(None, "c1", "Person", json!({"name": "Boris", "email": "b@mail.example"}), &tool("ti_rdap"))
        .await;
    kit.say(None, "c1", "Person", json!({"name": "Cleo"}), &Source::operator()).await;
    kit.sql(
        "UPDATE graph.statement SET first_seen = '2026-12-01T23:30:00Z', last_seen = '2026-12-05T08:00:00Z' \
         WHERE prop = 'email' AND value = $1",
        &["a@mail.example"],
    )
    .await;

    let value = |test: Value| kit.find(json!([{"value": test}]));
    // An email that ti_rdap gave; and an email, and something ti_rdap gave.
    assert_eq!(value(json!({"props": ["email"], "sources": ["ti_rdap"]})).await, ["Boris"]);
    let apart = json!([{"value": {"props": ["email"]}}, {"value": {"sources": ["ti_rdap"]}}]);
    assert_eq!(kit.find(apart).await, ["Anna", "Boris"]);
    assert_eq!(value(json!({"sources": ["operator", "revimg"]})).await, ["Anna", "Cleo"]);
    assert_eq!(value(json!({"evidence": [sha]})).await, ["Anna"]);
    assert_eq!(value(json!({"props": ["email"], "min_confidence": 0.8})).await, ["Anna", "Boris"]);
    assert_eq!(value(json!({"props": ["email"], "min_confidence": 0.81})).await, ["Boris"]);
    // Whole days, or to the second.
    assert_eq!(value(json!({"first_seen": {"from": "2026-12-01", "to": "2026-12-01"}})).await, ["Anna"]);
    assert_eq!(value(json!({"first_seen": {"to": "2026-12-01T23:29:59Z"}})).await, NONE);
    let last = json!({"last_seen": {"from": "2026-12-05T09:00:00+01:00", "to": "2026-12-05T09:00:00+01:00"}});
    assert_eq!(value(last).await, ["Anna"]);
    assert_eq!(
        kit.wrong_test(json!({"value": {"last_seen": {"from": "yesterday"}}})).await,
        [
            "set.find.where.0.value.last_seen.from: write a day as 2026-12-22, or a time as 2026-12-22T07:18:00Z"
        ]
    );
}

#[tokio::test]
async fn graph011_links_to_another_set() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna", "country": "ru"})).await;
    let boris = kit.put("c1", "Person", json!({"name": "Boris", "country": "de"})).await;
    let quay = kit.put("c1", "Company", json!({"name": "Quay Ltd"})).await;
    let dock = kit.put("c1", "Company", json!({"name": "Dock AG"})).await;
    for (name, owner) in [("anna_l", &anna), ("anna_2", &anna), ("boris_b", &boris)] {
        kit.put("c1", "UserAccount", json!({"username": name, "service": "Chirp", "owner": owner})).await;
    }
    kit.put("c1", "Ownership", json!({"owner": anna, "asset": quay, "percentage": "60 %"})).await;
    kit.put("c1", "Ownership", json!({"owner": boris, "asset": quay, "percentage": "40"})).await;
    kit.put("c1", "Ownership", json!({"owner": quay, "asset": dock, "percentage": "100"})).await;
    kit.put("c1", "Family", json!({"person": anna, "relative": boris})).await;

    let linked = |test: Value| kit.find(json!([{"linked": test}]));
    // "The accounts of these people."
    let russians = json!({"find": {"where": [{"value": {"props": ["country"], "is": ["ru"]}}]}});
    let accounts = json!([{"type": {"is": ["UserAccount"]}}, {"linked": {"to": russians, "by": ["owner"]}}]);
    let found = kit.explore(json!({"set": {"find": {"where": accounts}}, "columns": ["username"]})).await;
    assert_eq!(found["total"], 2);
    assert_eq!(linked(json!({"to": russians, "by": ["Ownership"]})).await, ["Quay Ltd"]);
    // Who owns, what is owned, seen from the entity in the list.
    assert_eq!(linked(json!({"by": ["Ownership"], "direction": "out"})).await, ["Anna", "Boris", "Quay Ltd"]);
    assert_eq!(linked(json!({"by": ["Ownership"], "direction": "in"})).await, ["Dock AG", "Quay Ltd"]);
    assert_eq!(linked(json!({"by": ["Interest"], "direction": "in"})).await, ["Dock AG", "Quay Ltd"]);
    // A tie without a direction counts from both ends.
    assert_eq!(linked(json!({"by": ["Family"], "direction": "in"})).await, ["Anna", "Boris"]);
    assert_eq!(linked(json!({"by": ["Family"], "direction": "out"})).await, ["Anna", "Boris"]);
    // What the link itself says.
    let most = json!([{"value": {"props": ["percentage"], "from": 50}}]);
    assert_eq!(linked(json!({"direction": "out", "link": most})).await, ["Anna", "Quay Ltd"]);
    // Shared by two.
    let people = json!({"find": {"where": [{"type": {"is": ["Person"]}}]}});
    assert_eq!(linked(json!({"to": people, "at_least": 2, "by": ["Interest"]})).await, ["Quay Ltd"]);
    let loner = json!([{"type": {"is": ["Company"]}}, {"not": {"linked": {"to": people}}}]);
    assert_eq!(kit.find(loner).await, ["Dock AG"]);
    // Two steps.
    let owned = json!({"find": {"where": [{"linked": {"to": {"ids": [anna]}, "by": ["Ownership"]}}]}});
    assert_eq!(linked(json!({"to": owned, "by": ["Ownership"], "direction": "in"})).await, ["Dock AG"]);

    let wrong = |by: &'static str| kit.wrong_test(json!({"linked": {"by": [by]}}));
    let at = "set.find.where.0.linked.by.0:";
    assert_eq!(
        wrong("Person").await,
        [format!(
            "{at} Person isn't a relationship; name one (Ownership), or a property that names an entity (owner)"
        )]
    );
    assert_eq!(
        wrong("Ownership:owner").await,
        [format!(
            "{at} owner is one end of a relationship: name the relationship (Ownership) and a direction"
        )]
    );
    assert_eq!(wrong("email").await, [format!("{at} email doesn't name another entity")]);
}

#[tokio::test]
async fn graph011_marks_and_what_is_not_in_the_graph_yet() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let twin = kit.put("c1", "Person", json!({"name": "Anna L"})).await;
    let boris = kit.put("c1", "Person", json!({"name": "Boris"})).await;
    kit.say(None, "c1", "Person", json!({"name": "Olga"}), &Source::operator()).await;
    kit.say(None, "c1", "Person", json!({"name": "Peter"}), &model_says("accepted")).await;
    // Only proposed, only turned down, and taken back: none of them is in the graph.
    kit.say(None, "c1", "Person", json!({"name": "Ghost"}), &model_says("proposed")).await;
    kit.say(None, "c1", "Person", json!({"name": "Wrong"}), &model_says("rejected")).await;
    let gone = kit.put("c1", "Person", json!({"name": "Gone"})).await;
    let mut tx = kit.db.begin().await.unwrap();
    let id: i64 = sqlx::query_scalar("SELECT id FROM graph.statement WHERE entity_id = $1")
        .bind(&gone)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    retract_statement(&mut tx, id, "operator", None).await.unwrap();
    tx.commit().await.unwrap();
    // A model's words about something that is there.
    kit.say(Some(&boris), "c1", "Person", json!({"email": "b@mail.example"}), &model_says("proposed")).await;
    kit.say(Some(&boris), "c1", "Person", json!({"country": "de"}), &model_says("rejected")).await;
    let (a, b) = if anna < twin { (&anna, &twin) } else { (&twin, &anna) };
    kit.sql(
        "INSERT INTO graph.merge_suggestion (id, case_id, entity_a, entity_b, reason, score)
         VALUES ('s1', 'c1', $1, $2, 'same name', 0.5)",
        &[a, b],
    )
    .await;

    assert_eq!(kit.find(json!([])).await, ["Anna", "Anna L", "Boris", "Olga", "Peter"]);
    let mark = |marks: Value| kit.find(json!([{"mark": marks}]));
    assert_eq!(mark(json!(["needs_you"])).await, ["Anna", "Anna L"]);
    assert_eq!(mark(json!(["not_checked"])).await, ["Boris"]);
    assert_eq!(mark(json!(["checked"])).await, ["Olga", "Peter"]);
    assert_eq!(mark(json!(["ruled_out", "needs_you"])).await, ["Anna", "Anna L", "Boris"]);
    // An import states values as the operator's, but nobody checked them one by one.
    let file = "f".repeat(64);
    kit.evidence(&file, "c1").await;
    let batch =
        stream::read(br#"{"id": "q", "schema": "Person", "properties": {"name": ["Quinn"]}}"#).unwrap();
    let mut tx = kit.db.begin().await.unwrap();
    let what = Load { kind: "ftm", evidence_sha256: &file, source: None };
    imports::load(&mut tx, "c1", batch, what).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(kit.find(json!([{"value": {"props": ["name"], "is": ["Quinn"]}}])).await, ["Quinn"]);
    assert_eq!(mark(json!(["checked"])).await, ["Olga", "Peter"]);
    // What isn't live can't be found by its value either.
    assert_eq!(kit.find(json!([{"value": {"props": ["email"]}}])).await, NONE);

    let shown = kit.explore(json!({"set": {"ids": [boris]}, "columns": ["name", "email"]})).await;
    let shown = &shown["items"][0];
    assert_eq!(shown["marks"], json!(["not_checked", "ruled_out"]));
    assert_eq!((&shown["values"]["email"], &shown["sources"]), (&Value::Null, &json!(["ti_test"])));
}

#[tokio::test]
async fn graph011_merged_entities_are_one_until_the_merge_is_undone() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna", "country": "ru"})).await;
    let twin = kit.put("c1", "Person", json!({"name": "Anya", "email": "a@mail.example"})).await;
    let third = kit.put("c1", "Person", json!({"name": "A. L.", "birthDate": "1980"})).await;
    let account = kit.put("c1", "UserAccount", json!({"username": "anya", "owner": third})).await;
    // One into the next into the last.
    kit.merge(&twin, &third).await;
    let merge = kit.merge(&anna, &twin).await;

    let both = json!([{"value": {"props": ["country"]}}, {"value": {"props": ["birthDate"]}}]);
    let found = kit.explore(json!({"set": {"find": {"where": both}}, "columns": ["name"]})).await;
    assert_eq!((&found["total"], &found["items"][0]["id"]), (&json!(1), &json!(anna)));
    let names = found["items"][0]["values"]["name"]["values"].as_array().unwrap();
    assert_eq!(
        names.iter().map(|v| v["value"].as_str().unwrap()).collect::<Vec<_>>(),
        ["Anna", "Anya", "A. L."]
    );
    // By any of its ids, once.
    assert_eq!(kit.ids(json!({"ids": [twin, third, anna, "nobody"]})).await, [anna.as_str()]);
    let holds = |id: &str| json!({"find": {"where": [{"value": {"props": ["owner"], "is": [id]}}]}});
    assert_eq!(kit.ids(holds(&twin)).await, [account.as_str()]);
    let owned = json!({"find": {"where": [{"linked": {"to": {"ids": [twin]}, "by": ["owner"]}}]}});
    assert_eq!(kit.ids(owned).await, [account.as_str()]);
    let row = kit.explore(json!({"set": {"ids": [account]}, "columns": ["owner"]})).await;
    assert_eq!(row["items"][0]["values"]["owner"]["values"][0]["entity"]["id"], json!(anna));
    let by_owner = kit.counts(json!({"ids": [account]}), json!([{"by": {"prop": "owner"}}])).await;
    let bucket = &by_owner["counts"][0]["buckets"][0];
    assert_eq!((&bucket["value"], &bucket["n"]), (&json!(anna), &json!(1)));
    assert_eq!(bucket["label"], row["items"][0]["values"]["owner"]["values"][0]["entity"]["caption"]);

    kit.undo(&merge).await;
    assert_eq!(kit.explore(json!({"set": {"find": {"where": both}}})).await["total"], 0);
    let mut now = kit.ids(json!({"ids": [third, anna]})).await;
    now.sort();
    let mut two = vec![anna.clone(), twin.clone()];
    two.sort();
    assert_eq!(now, two);
}

#[tokio::test]
async fn graph011_pages_go_through_a_set_once_in_order() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    for n in 0..23 {
        // Ties, several values, and some without one.
        let mut props = json!({"name": format!("P{:02}", n % 7)});
        if n % 3 != 0 {
            props["birthDate"] = json!([format!("19{}", 60 + n % 5), format!("19{}", 80 + n % 4)]);
        }
        kit.put(if n % 2 == 0 { "c1" } else { "c2" }, "Person", props).await;
    }
    let sorts = [
        json!([]),
        json!([{"by": {"field": "caption"}}]),
        json!([{"by": {"field": "caption"}, "desc": true}, {"by": {"prop": "birthDate"}}]),
        json!([{"by": {"prop": "birthDate"}, "desc": true}]),
        json!([{"by": {"field": "case"}}, {"by": {"prop": "birthDate"}}, {"by": {"field": "last_seen"}}]),
        json!([{"by": {"field": "first_seen"}, "desc": true}]),
        json!([{"by": {"field": "type"}}, {"by": {"field": "updated"}}]),
    ];
    for sort in sorts {
        let ask = |limit: usize, cursor: Value| {
            let set = json!({"find": {"where": []}});
            json!({"set": set, "sort": sort, "limit": limit, "cursor": cursor, "columns": ["birthDate"]})
        };
        let whole = kit.explore(ask(100, Value::Null)).await;
        let whole = whole["items"].as_array().unwrap().clone();
        assert_eq!(whole.len(), 23);
        let (mut pieces, mut cursor) = (Vec::new(), Value::Null);
        loop {
            let page = kit.explore(ask(4, cursor)).await;
            assert_eq!(page["total"], 23);
            pieces.extend(page["items"].as_array().unwrap().iter().cloned());
            cursor = page["next_cursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        assert_eq!(pieces, whole, "{sort}");
    }
    let sort = json!([{"by": {"prop": "birthDate"}, "desc": true}]);
    let body = json!({"set": {"find": {"where": []}}, "sort": sort, "limit": 100, "columns": ["birthDate"]});
    let sorted = kit.explore(body.clone()).await;
    let latest = |item: &Value| {
        let values = item["values"]["birthDate"]["values"].as_array();
        values.map(|v| v.iter().map(|v| v["value"].as_str().unwrap().to_owned()).max().unwrap())
    };
    let keys: Vec<_> = sorted["items"].as_array().unwrap().iter().map(latest).collect();
    // Highest first, then those without one.
    assert!(keys.is_sorted_by(|a, b| b.is_none() || a >= b && a.is_some()), "{keys:?}");
    assert_eq!(keys.iter().filter(|key| key.is_none()).count(), 8);

    // A place in one order means nothing in another.
    let page = kit.explore(json!({"set": {"find": {"where": []}}, "limit": 4})).await;
    let mut other = body;
    other["cursor"] = page["next_cursor"].clone();
    let refused = kit.refused("POST", "/api/explore", other.clone()).await;
    assert_eq!(refused, ["cursor: this cursor is from another search"]);
    other["cursor"] = json!("nonsense");
    assert_eq!(kit.refused("POST", "/api/explore", other).await, refused);
    let wrong = json!({"set": {"ids": []}, "limit": 501, "columns": ["name"]});
    assert_eq!(kit.refused("POST", "/api/explore", wrong).await, ["limit: from 1 to 500"]);
    let wrong = json!({"set": {"ids": []}, "columns": ["nme"], "sort": [{"by": {"prop": "owner"}}]});
    assert_eq!(
        kit.refused("POST", "/api/explore", wrong).await,
        [
            "columns.0: no property is called nme",
            "sort.0.by.prop: owner names another entity, which has no order",
        ]
    );
}

#[tokio::test]
async fn graph011_a_row_shows_what_is_said_and_by_whom() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let sha = "a".repeat(64);
    kit.evidence(&sha, "c1").await;
    let photo = Source { evidence_sha256: Some(sha.clone()), ..tool("revimg") };
    let emails: Vec<String> = (0..25).map(|n| format!("a{n}@mail.example")).collect();
    let props = json!({"name": "Anna", "notes": "x".repeat(1500)});
    let anna = kit.say(None, "c1", "Person", props, &tool("ti_rdap")).await;
    kit.say(Some(&anna), "c1", "Person", json!({"name": "Anna"}), &photo).await;
    kit.say(Some(&anna), "c1", "Person", json!({"email": emails}), &Source::operator()).await;

    let body = json!({"set": {"ids": [anna]}, "columns": ["name", "email", "notes", "country"]});
    let found = kit.explore(body).await;
    let item = &found["items"][0];
    assert_eq!(item["case"], json!({"id": "c1", "title": "Port Verra"}));
    assert_eq!(item["sources"], json!(["operator", "revimg", "ti_rdap"]));
    assert_eq!(item["marks"], json!(["checked"]));
    assert_eq!(
        item["values"]["name"],
        json!({"total": 1, "values": [
            {"value": "Anna", "cut": false, "entity": null, "sources": ["ti_rdap", "revimg"], "evidence": [sha]}
        ]})
    );
    assert_eq!(item["values"]["email"]["total"], 25);
    assert_eq!(item["values"]["email"]["values"].as_array().unwrap().len(), 20);
    let notes = &item["values"]["notes"]["values"][0];
    assert_eq!((notes["value"].as_str().unwrap().len(), &notes["cut"]), (1000, &json!(true)));
    assert_eq!(item["values"].get("country"), None);
}

#[tokio::test]
async fn graph011_each_count_has_the_test_that_keeps_it() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = json!({"name": "Anna", "country": ["ru", "de"], "birthDate": "1980-05-17"});
    let anna = kit.put("c1", "Person", anna).await;
    kit.put("c1", "Person", json!({"name": "ANNA", "country": "ru", "birthDate": "1980"})).await;
    kit.put("c2", "Person", json!({"name": "Boris", "birthDate": "1980-02", "notes": "y".repeat(1200)}))
        .await;
    kit.put("c2", "Company", json!({"name": "Quay Ltd", "country": "ru"})).await;
    kit.say(None, "c2", "Company", json!({"name": "Dock AG"}), &Source::operator()).await;
    kit.put("c1", "UserAccount", json!({"username": "anna", "owner": anna})).await;
    kit.sql("UPDATE graph.statement SET last_seen = '2028-02-29T23:59:59.5Z' WHERE value = $1", &["ANNA"])
        .await;

    let all = json!({"find": {"where": []}});
    let by = json!([
        {"by": {"field": "type"}}, {"by": {"field": "case"}}, {"by": {"field": "source"}},
        {"by": {"field": "mark"}}, {"by": {"field": "prop"}}, {"by": {"field": "last_seen"}, "per": "month"},
        {"by": {"prop": "country"}}, {"by": {"prop": "name"}}, {"by": {"prop": "birthDate"}, "per": "month"},
        {"by": {"prop": "notes"}},
    ]);
    let counted = kit.counts(all.clone(), by).await;
    assert_eq!(counted["total"], 6);
    let short = |n: usize| {
        let buckets = counted["counts"][n]["buckets"].as_array().unwrap();
        let line = |b: &Value| format!("{} {}", b["value"].as_str().unwrap(), b["n"]);
        buckets.iter().map(line).collect::<Vec<_>>()
    };
    assert_eq!(short(0), ["Person 3", "Company 2", "UserAccount 1"]);
    assert_eq!(short(1), ["c1 3", "c2 3"]);
    assert_eq!(counted["counts"][1]["buckets"][0]["label"], "Port Verra");
    assert_eq!(short(2), ["ti_test 5", "operator 1"]);
    assert_eq!(short(3), ["checked 1"]);
    assert_eq!(short(5)[1], "2028-02 1");
    assert_eq!(short(6), ["ru 3", "de 1"]);
    assert_eq!((&counted["counts"][6]["with"], &counted["counts"][6]["values"]), (&json!(3), &json!(2)));
    // One name, however it is written.
    assert_eq!(short(7), ["ANNA 2", "Boris 1", "Dock AG 1", "Quay Ltd 1"]);
    // A year isn't a month: it is counted as what it is.
    assert_eq!(short(8), ["1980 1", "1980-02 1", "1980-05 1"]);
    for bucket in counted["counts"].as_array().unwrap().iter().flat_map(|c| c["buckets"].as_array().unwrap())
    {
        let kept = kit.explore(json!({"set": {"find": {"where": [bucket["test"]]}}})).await;
        assert_eq!(kept["total"], bucket["n"], "{bucket}");
    }

    let few = json!({"set": all, "by": [{"by": {"prop": "name"}}], "limit": 1});
    let (_, few) = kit.call("POST", "/api/explore/counts", Some(&few)).await;
    assert_eq!(few["counts"][0]["values"], 4);
    assert_eq!(few["counts"][0]["buckets"].as_array().unwrap().len(), 1);
    let none = kit.counts(json!({"ids": []}), json!([{"by": {"field": "type"}}])).await;
    let empty = json!([{"by": {"by": {"field": "type"}}, "with": 0, "values": 0, "buckets": []}]);
    assert_eq!(none, json!({"total": 0, "counts": empty}));
    let wrong = json!({"set": {"ids": []}, "by": [{"by": {"prop": "name"}, "per": "year"}]});
    assert_eq!(kit.refused("POST", "/api/explore/counts", wrong).await.len(), 1);
}

#[tokio::test]
async fn graph011_a_saved_query_is_asked_again_and_a_fixed_list_stays() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna", "country": "ru"})).await;
    kit.put("c2", "Person", json!({"name": "Boris", "country": "ru"})).await;
    let russians = json!({"find": {"where": [{"value": {"props": ["country"], "is": ["ru"]}}]}});
    let sort = json!([{"by": {"field": "caption"}, "desc": true}]);
    let body = json!({"name": " Russians ", "note": "n", "set": russians, "columns": ["name"], "sort": sort});
    let live = kit.save(body).await;
    assert_eq!(
        (&live["name"], &live["kind"], &live["size"]),
        (&json!("Russians"), &json!("query"), &Value::Null)
    );
    assert_eq!((&live["set"], &live["columns"], &live["sort"]), (&russians, &json!(["name"]), &sort));
    let fixed = kit.save(json!({"name": "As of now", "set": russians, "fixed": true})).await;
    assert_eq!((&fixed["kind"], &fixed["size"], &fixed["set"]), (&json!("list"), &json!(2), &Value::Null));
    let of_case = kit.save(json!({"name": "Of c1", "case_id": "c1", "set": russians})).await;

    let cleo = kit.put("c1", "Person", json!({"name": "Cleo", "country": "ru"})).await;
    let saved = |set: &Value| json!({"saved": set["id"]});
    assert_eq!(kit.found(saved(&live)).await, ["Anna", "Boris", "Cleo"]);
    assert_eq!(kit.found(saved(&fixed)).await, ["Anna", "Boris"]);
    assert_eq!(kit.found(saved(&of_case)).await, ["Anna", "Cleo"]);
    // One in another, and what one has and the other hasn't.
    let new = json!([{"in": saved(&live)}, {"not": {"in": saved(&fixed)}}]);
    assert_eq!(kit.find(new.clone()).await, ["Cleo"]);
    let news = kit.save(json!({"name": "New", "set": {"find": {"where": new}}})).await;
    assert_eq!(kit.found(saved(&news)).await, ["Cleo"]);

    // A list is changed by what goes in and out, a query by another query.
    let uri = |set: &Value| format!("/api/sets/{}", set["id"].as_str().unwrap());
    let (_, changed) = kit.call("PATCH", &uri(&fixed), Some(&json!({"add": [cleo], "remove": [anna]}))).await;
    assert_eq!(changed["size"], 2);
    assert_eq!(kit.found(saved(&fixed)).await, ["Boris", "Cleo"]);
    let body = json!({"name": "Germans", "set": {"find": {"where": [{"case": ["c2"]}]}}, "sort": []});
    let (_, changed) = kit.call("PATCH", &uri(&live), Some(&body)).await;
    assert_eq!((&changed["name"], &changed["columns"]), (&json!("Germans"), &json!(["name"])));
    assert_eq!((&changed["sort"], &changed["note"]), (&json!([]), &json!("n")));
    assert_eq!(kit.found(saved(&live)).await, ["Boris"]);
    let refused = kit.refused("PATCH", &uri(&live), json!({"add": [cleo]})).await;
    assert_eq!(refused, ["add: this set is a query, and has no list to add to or remove from"]);
    let refused = kit.refused("PATCH", &uri(&fixed), json!({"set": russians})).await;
    assert_eq!(refused, ["set: a fixed list is changed with add and remove, a query with another query"]);
    // Not from itself, straight or by way of another.
    let itself = json!({"set": {"find": {"where": [{"in": saved(&news)}]}}});
    let refused = kit.refused("PATCH", &uri(&live), itself).await;
    assert_eq!(
        refused,
        ["set.find.where.0.in.saved: the saved set \"New\" can't be used: a set can't be made from itself"]
    );

    let names = |sets: &Value| {
        let sets = sets["items"].as_array().unwrap();
        let mut names: Vec<_> = sets.iter().map(|s| s["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        names
    };
    let (_, all) = kit.call("GET", "/api/sets", None).await;
    assert_eq!(names(&all), ["As of now", "Germans", "New", "Of c1"]);
    let (_, of_c2) = kit.call("GET", "/api/sets?case_id=c2", None).await;
    assert_eq!(names(&of_c2), ["As of now", "Germans", "New"]);

    // One that another is made from stays.
    let (status, answer) = kit.call("DELETE", &uri(&live), None).await;
    assert_eq!((status, &answer["detail"]), (409, &json!("other saved sets use this one: \"New\"")));
    for set in [&news, &live] {
        assert_eq!(kit.call("DELETE", &uri(set), None).await.0, 204);
        assert_eq!(kit.call("GET", &uri(set), None).await.0, 404);
        assert_eq!(kit.call("DELETE", &uri(set), None).await.0, 404);
    }
    let gone = kit.refused("POST", "/api/explore", json!({"set": saved(&live)})).await;
    assert_eq!(gone, ["set.saved: there is no such saved set"]);
    assert_eq!(kit.find(json!([])).await, ["Anna", "Boris", "Cleo"]);

    let audited: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT action, case_id FROM core.audit_log WHERE subject_type = 'entity_set' ORDER BY id",
    )
    .fetch_all(kit.db.pool())
    .await
    .unwrap();
    let actions: Vec<_> =
        audited.iter().map(|(action, _)| action.trim_start_matches("entity_set.")).collect();
    assert_eq!(actions, ["create", "create", "create", "create", "update", "update", "delete", "delete"]);
    assert_eq!(audited[2].1.as_deref(), Some("c1"));
}

#[tokio::test]
async fn graph011_a_set_of_a_case_stays_in_it_and_goes_with_it() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let twin = kit.put("c1", "Person", json!({"name": "Anya"})).await;
    let boris = kit.put("c2", "Person", json!({"name": "Boris"})).await;
    let outside = json!({"name": "x", "case_id": "c1", "set": {"ids": [anna, boris]}});
    assert_eq!(
        kit.refused("POST", "/api/sets", outside).await,
        [format!("set.ids.1: there is no entity {boris} in this case")]
    );
    let nowhere = json!({"name": "x", "case_id": "c9", "set": {"ids": []}});
    assert_eq!(kit.refused("POST", "/api/sets", nowhere).await, ["case_id: there is no such case"]);
    let nameless = json!({"name": "  ", "set": {"ids": []}});
    assert_eq!(kit.refused("POST", "/api/sets", nameless).await, ["name: from 1 to 200 characters"]);

    // Kept as given: a merge joins them, undoing it parts them, and taking one out takes both.
    let list = kit.save(json!({"name": "Two", "case_id": "c1", "set": {"ids": [anna, twin, anna]}})).await;
    let everywhere = kit.save(json!({"name": "All", "set": {"ids": [anna, boris]}})).await;
    let saved = json!({"saved": list["id"]});
    let merge = kit.merge(&anna, &twin).await;
    assert_eq!(kit.found(saved.clone()).await.len(), 1);
    kit.undo(&merge).await;
    assert_eq!(kit.found(saved.clone()).await, ["Anna", "Anya"]);
    kit.merge(&anna, &twin).await;
    let uri = format!("/api/sets/{}", list["id"].as_str().unwrap());
    let (_, emptied) = kit.call("PATCH", &uri, Some(&json!({"remove": [twin]}))).await;
    assert_eq!(emptied["size"], 0);

    kit.sql(r#"DELETE FROM core."case" WHERE id = $1"#, &["c1"]).await;
    assert_eq!(kit.call("GET", &uri, None).await.0, 404);
    assert_eq!(kit.found(json!({"saved": everywhere["id"]})).await, ["Boris"]);
}

#[tokio::test]
async fn graph011_a_scope_is_a_wall() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let boris = kit.put("c2", "Person", json!({"name": "Boris"})).await;
    // Whatever the search says, only the cases the caller allows are read.
    let sets = [
        json!({"find": {"where": []}}),
        json!({"ids": [anna, boris]}),
        json!({"find": {"where": [{"not": {"case": ["c1"]}}]}}),
        json!({"find": {"where": [{"case": ["c2"]}]}}),
        json!({"find": {"where": [{"any": [{"case": ["c2"]}, {"in": {"ids": [boris]}}]}]}}),
        json!({"find": {"where": [{"value": {"contains": "o"}}]}}),
    ];
    for (n, set) in sets.into_iter().enumerate() {
        let set = serde_json::from_value(set).unwrap();
        let mut tx = run::begin(&kit.db).await.unwrap();
        let asked = Asked::new(&mut tx, &set, &[], Some(vec!["c1".to_owned()])).await.unwrap();
        let (found, total) = run::members(&mut tx, &asked, 10).await.unwrap();
        let expected = if n < 2 { vec![anna.clone()] } else { Vec::new() };
        assert_eq!(found.into_iter().map(|m| m.id).collect::<Vec<_>>(), expected, "{set:?}");
        assert_eq!(total, i64::try_from(expected.len()).unwrap());
    }
}

#[tokio::test]
async fn graph011_a_search_that_takes_too_long_says_so() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.put("c1", "Person", json!({"name": "Anna"})).await;
    let mut tx = run::begin(&kit.db).await.unwrap();
    // Reading only: a search can't change the graph, whatever it is made of.
    assert!(
        refresh_entity(&mut tx, &anna).await.is_err() || {
            let written = sqlx::query("UPDATE graph.entity SET caption = ''").execute(&mut *tx).await;
            written.is_err()
        }
    );
    let mut tx = run::begin(&kit.db).await.unwrap();
    sqlx::query("SET LOCAL statement_timeout = '50ms'").execute(&mut *tx).await.unwrap();
    let slow = sqlx::query("SELECT pg_sleep(5)").execute(&mut *tx).await.unwrap_err();
    let slow = heimdall_explore::ExploreError::from(slow);
    assert!(matches!(slow, heimdall_explore::ExploreError::TooSlow), "{slow:?}");
}

#[tokio::test]
async fn graph011_the_vocabulary_names_types_links_and_properties() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let (status, known) = kit.call("GET", "/api/explore/vocabulary", None).await;
    assert_eq!(status, 200);
    let named = |list: &str, name: &str| {
        let list = known[list].as_array().unwrap();
        list.iter().find(|entry| entry["name"] == name).unwrap_or_else(|| panic!("{name}")).clone()
    };
    assert_eq!(
        named("types", "Ownership")["link"],
        json!({"from": "owner", "to": "asset", "directed": true})
    );
    let company = named("types", "Company");
    assert!(company["kind_of"].as_array().unwrap().contains(&json!("LegalEntity")), "{company}");
    let email = named("properties", "email");
    assert_eq!(
        (&email["of"], &email["kind"], &email["range"]),
        (&json!("LegalEntity"), &json!("email"), &Value::Null)
    );
    // Every property it lists can be asked for, shown and counted.
    let props: Vec<&Value> = known["properties"].as_array().unwrap().iter().map(|p| &p["name"]).collect();
    for some in props.chunks(100) {
        kit.find(json!([{"value": {"props": some}}])).await;
    }
    for some in props.chunks(10) {
        let by: Vec<Value> = some.iter().map(|name| json!({"by": {"prop": name}})).collect();
        kit.counts(json!({"ids": []}), json!(by)).await;
    }
}
