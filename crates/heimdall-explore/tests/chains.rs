//! GRAPH-012 on a real database, through the routes: chains between two things or sets, searches
//! run from another start, and the most connected things. Skipped without the test Postgres
//! (docs/08 §8). `random.rs` compares many more chains with a second implementation.
#![allow(clippy::unwrap_used)]

mod kit;

use heimdall_explore::query::{Chains, Connected};
use heimdall_explore::{chains, connected, run};
use heimdall_graph::service::Source;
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

impl Kit {
    async fn person(&self, case: &str, name: &str) -> String {
        self.put(case, "Person", json!({"name": name})).await
    }

    async fn company(&self, case: &str, name: &str) -> String {
        self.put(case, "Company", json!({"name": name})).await
    }

    async fn owns(&self, case: &str, owner: &str, asset: &str) -> String {
        self.put(case, "Ownership", json!({"owner": owner, "asset": asset})).await
    }

    async fn chains(&self, body: Value) -> Value {
        let (status, answer) = self.call("POST", "/api/explore/chains", Some(&body)).await;
        assert_eq!(status, 200, "{body}: {answer}");
        answer
    }

    /// Chains from one entity to another, `more` added to the question, as `Anna - Quay - Boris`.
    async fn between(&self, from: &str, to: &str, more: Value) -> Vec<String> {
        let mut body = json!({"from": {"ids": [from]}, "to": {"ids": [to]}});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        lines(&self.chains(body).await)
    }

    async fn most(&self, body: Value) -> Vec<String> {
        let (status, answer) = self.call("POST", "/api/explore/connected", Some(&body)).await;
        assert_eq!(status, 200, "{body}: {answer}");
        let line = |item: &Value| {
            let by = item["by"].as_array().unwrap().iter();
            let by = by.map(|by| format!("{} {}", by["name"].as_str().unwrap(), by["links"]));
            let by = by.collect::<Vec<_>>().join(", ");
            format!(
                "{} {}/{}: {by}",
                item["entity"]["caption"].as_str().unwrap(),
                item["things"],
                item["links"]
            )
        };
        answer["items"].as_array().unwrap().iter().map(line).collect()
    }
}

fn lines(answer: &Value) -> Vec<String> {
    let line = |chain: &Value| {
        let things = chain["things"].as_array().unwrap();
        assert_eq!(chain["length"], things.len() - 1);
        let links = chain["links"].as_array().unwrap();
        assert_eq!(links.len(), things.len() - 1);
        assert!(links.iter().all(|links| !links.as_array().unwrap().is_empty()), "{chain}");
        things.iter().map(|t| t["caption"].as_str().unwrap()).collect::<Vec<_>>().join(" - ")
    };
    answer["chains"].as_array().unwrap().iter().map(line).collect()
}

#[tokio::test]
async fn graph012_the_shortest_chains_with_the_evidence_of_each_link() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let sha = "a".repeat(64);
    kit.evidence(&sha, "c1").await;
    let register = Source { evidence_sha256: Some(sha.clone()), ..tool("inv_company") };
    let (anna, boris) = (kit.person("c1", "Anna").await, kit.person("c1", "Boris").await);
    let quay = kit.company("c1", "Quay").await;
    let owns = json!({"owner": anna, "asset": quay, "percentage": "60", "startDate": "2019"});
    let owns = kit.say(None, "c1", "Ownership", owns, &register).await;
    kit.put("c1", "Directorship", json!({"director": boris, "organization": quay, "role": "chair"})).await;
    // A second way, one link longer, and one longer still.
    let dock = kit.company("c1", "Dock").await;
    kit.owns("c1", &anna, &dock).await;
    let account = kit.put("c1", "UserAccount", json!({"username": "bb", "owner": boris})).await;
    let dock_mail = kit.say(Some(&dock), "c1", "Company", json!({"phone": "+4930123456"}), &tool("a")).await;
    kit.say(Some(&account), "c1", "UserAccount", json!({"phone": "+4930123456"}), &tool("b")).await;

    let answer = kit.chains(json!({"from": {"ids": [anna]}, "to": {"ids": [boris]}})).await;
    assert_eq!(lines(&answer), ["Anna - Quay - Boris"]);
    assert_eq!(
        (&answer["total"], &answer["more"], &answer["searched"]),
        (&json!(1), &json!(false), &json!(2))
    );
    assert_eq!((&answer["from"], &answer["to"], &answer["stopped"]), (&json!(1), &json!(1), &Value::Null));
    let things = &answer["chains"][0]["things"];
    assert_eq!(
        things[1],
        json!({"id": quay, "case": {"id": "c1", "title": "Port Verra"}, "schema": "Company", "caption": "Quay"})
    );
    let first = &answer["chains"][0]["links"][0];
    assert_eq!(first.as_array().unwrap().len(), 1);
    for (key, value) in [
        ("kind", json!("relation")),
        ("name", json!("Ownership")),
        ("label", json!("owns")),
        ("forward", json!(true)),
        ("relation", json!(owns)),
        ("values", json!({"percentage": ["60"], "startDate": ["2019"]})),
        ("sources", json!(["inv_company"])),
        ("evidence", json!([sha])),
    ] {
        assert_eq!(first[0][key], value, "{key}");
    }
    // Boris directs Quay: seen from Quay, the link runs back.
    let second = &answer["chains"][0]["links"][1][0];
    assert_eq!((&second["label"], &second["forward"]), (&json!("directs"), &json!(false)));

    // The other way round it is the same chain.
    assert_eq!(kit.between(&boris, &anna, json!({})).await, ["Boris - Quay - Anna"]);
    let two = ["Anna - Quay - Boris", "Anna - Dock - bb - Boris"];
    assert_eq!(kit.between(&anna, &boris, json!({"longer": 1})).await, two);
    assert_eq!(kit.between(&anna, &boris, json!({"longer": 1, "limit": 1})).await, two[..1]);
    assert_eq!(kit.between(&anna, &boris, json!({"longer": 1, "max_links": 2})).await, two[..1]);
    assert_eq!(kit.between(&anna, &boris, json!({"max_links": 1})).await, NONE);
    // Round what is already known.
    let avoid = json!({"avoid": {"ids": [quay]}});
    let answer = kit.between(&anna, &boris, avoid.clone()).await;
    assert_eq!(answer, two[1..]);
    // Only by some links; the phone they share is one of its own.
    assert_eq!(kit.between(&anna, &boris, json!({"by": ["Ownership"]})).await, NONE);
    assert_eq!(kit.between(&anna, &boris, json!({"by": ["Interest"]})).await, two[..1]);
    let by = json!({"by": ["Ownership", "owner"]});
    assert_eq!(kit.between(&anna, &boris, by).await, NONE);
    let by = json!({"by": ["Ownership", "owner"], "shared": ["phone"]});
    assert_eq!(kit.between(&anna, &boris, by).await, two[1..]);
    let mut body = json!({"from": {"ids": [dock_mail]}, "to": {"ids": [boris]}});
    body["max_links"] = json!(2);
    let answer = kit.chains(body).await;
    let (shared, owner) = (&answer["chains"][0]["links"][0][0], &answer["chains"][0]["links"][1][0]);
    assert_eq!(
        (&shared["kind"], &shared["name"], &shared["forward"]),
        (&json!("value"), &json!("phone"), &Value::Null)
    );
    assert_eq!((&shared["value"], &shared["sources"]), (&json!("+4930123456"), &json!(["a", "b"])));
    assert_eq!(
        (&owner["kind"], &owner["name"], &owner["forward"]),
        (&json!("property"), &json!("owner"), &json!(true))
    );
    assert_eq!(owner["sources"], json!(["ti_test"]));
}

#[tokio::test]
async fn graph012_chains_go_round_what_connects_everything() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let mail = kit.put("c1", "HdDomain", json!({"name": "mail.example"})).await;
    let mut people = Vec::new();
    for n in 0..6 {
        let phone = format!("+49301234{n:02}");
        let person = json!({"name": format!("P{n}"), "country": "de", "phone": [phone, "+4930999999"]});
        let person = kit.put("c1", "Person", person).await;
        kit.put("c1", "UnknownLink", json!({"subject": person, "object": mail})).await;
        people.push(person);
    }
    let (a, b) = (&people[0], &people[1]);
    // All six are one link from the domain, and share a phone number.
    assert_eq!(kit.between(a, b, json!({})).await, ["P0 - P1"]);
    assert_eq!(kit.between(a, b, json!({"shared": []})).await, ["P0 - mail.example - P1"]);
    // Six is no more than six, but more than five.
    assert_eq!(kit.between(a, b, json!({"hub": 6})).await, ["P0 - P1"]);
    let ask = |more: Value| {
        let mut body = json!({"from": {"ids": [a]}, "to": {"ids": [b]}, "hub": 5});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        kit.chains(body)
    };
    let answer = ask(json!({})).await;
    assert_eq!(lines(&answer), NONE);
    // Nothing was left to look at, whatever the length.
    assert_eq!((&answer["searched"], &answer["stopped"]), (&json!(5), &Value::Null));
    let hub = |hub: &Value| (hub["thing"]["caption"].clone(), hub["value"].clone(), hub["n"].clone());
    let hubs: Vec<_> = answer["hubs"].as_array().unwrap().iter().map(hub).collect();
    let phone = json!({"case_id": "c1", "kind": "phone", "value": "+4930999999"});
    assert_eq!(answer["hubs_total"], 2);
    assert!(hubs.contains(&(Value::Null, phone, json!(6))), "{hubs:?}");
    assert!(hubs.contains(&(json!("mail.example"), Value::Null, json!(6))), "{hubs:?}");
    // Unless it is asked for, or an end itself.
    let through = ask(json!({"through": [mail]})).await;
    assert_eq!(lines(&through), ["P0 - mail.example - P1"]);
    let through = ask(json!({"through": [mail], "avoid": {"ids": [mail]}})).await;
    assert_eq!(lines(&through), NONE);
    assert_eq!(kit.between(a, &mail, json!({"hub": 5})).await, ["P0 - mail.example"]);
    // A country is only a link when it is asked for, and then a hub like any other.
    assert_eq!(kit.between(a, b, json!({"shared": ["country"], "hub": 5, "max_links": 1})).await, NONE);
    let country = json!({"shared": ["country"], "hub": 6, "max_links": 1});
    assert_eq!(kit.between(a, b, country).await, ["P0 - P1"]);

    // Of chains of one length, the one through what has fewer links comes first.
    let small = kit.put("c1", "HdDomain", json!({"name": "small.example"})).await;
    for person in [a, b] {
        kit.put("c1", "UnknownLink", json!({"subject": person, "object": small})).await;
    }
    let both = kit.between(a, b, json!({"shared": []})).await;
    assert_eq!(both, ["P0 - small.example - P1", "P0 - mail.example - P1"]);
}

#[tokio::test]
async fn graph012_between_two_sets_and_within_one() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let (anna, boris, cleo) =
        (kit.person("c1", "Anna").await, kit.person("c1", "Boris").await, kit.person("c1", "Cleo").await);
    let (quay, dock) = (kit.company("c1", "Quay").await, kit.company("c1", "Dock").await);
    let account = kit.put("c1", "UserAccount", json!({"username": "cc", "owner": cleo})).await;
    kit.owns("c1", &anna, &quay).await;
    kit.owns("c1", &boris, &quay).await;
    kit.owns("c1", &boris, &dock).await;
    kit.owns("c1", &cleo, &dock).await;

    // How three are connected with each other: each pair once, never through the third.
    let three = json!({"ids": [anna, boris, cleo]});
    let answer = kit.chains(json!({"from": three, "longer": 2})).await;
    assert_eq!(lines(&answer).len(), 2);
    let two = lines(&answer);
    let through = |name: &str| two.iter().filter(|line| line.contains(name)).count();
    assert_eq!((through("Quay"), through("Dock"), answer["both"].clone()), (1, 1, json!(0)));

    // An end is any of the set, and a chain stops at the first it meets.
    let people = json!({"find": {"where": [{"type": {"is": ["Person"]}}]}});
    let accounts = json!({"find": {"where": [{"type": {"is": ["UserAccount"]}}]}});
    let answer = kit.chains(json!({"from": people, "to": accounts, "longer": 2})).await;
    assert_eq!(lines(&answer), ["Cleo - cc"]);
    assert_eq!((&answer["from"], &answer["to"]), (&json!(3), &json!(1)));

    // Something in both sets is named, and is an end of either.
    let body = json!({"from": {"ids": [anna, boris]}, "to": {"ids": [boris, cleo]}});
    let answer = kit.chains(body).await;
    assert_eq!(lines(&answer).len(), 2);
    assert_eq!((&answer["both"], &answer["in_both"][0]["caption"]), (&json!(1), &json!("Boris")));
    let same = kit.chains(json!({"from": {"ids": [anna]}, "to": {"ids": [anna]}})).await;
    assert_eq!((lines(&same).len(), &same["both"]), (0, &json!(1)));

    // Nothing in a set is no error, and is said.
    let answer = kit.chains(json!({"from": {"ids": [anna]}, "to": {"ids": ["nobody"]}})).await;
    assert_eq!((lines(&answer).len(), &answer["to"], &answer["searched"]), (0, &json!(0), &json!(5)));
    // A relationship is a link, not an end.
    let links = json!({"find": {"of": "links", "where": []}});
    assert_eq!(kit.chains(json!({"from": links, "to": {"ids": [account]}})).await["from"], 0);
}

#[tokio::test]
async fn graph012_what_is_only_proposed_or_merged() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let (anna, boris) = (kit.person("c1", "Anna").await, kit.person("c1", "Boris").await);
    let quay = kit.say(None, "c1", "Company", json!({"name": "Quay"}), &model_says("proposed")).await;
    kit.owns("c1", &anna, &quay).await;
    kit.owns("c1", &boris, &quay).await;
    // A company that only a model names isn't in the graph, nor is a phone that only it gives.
    let phone = json!({"phone": "+4930123456"});
    kit.say(Some(&anna), "c1", "Person", phone.clone(), &tool("a")).await;
    kit.say(Some(&boris), "c1", "Person", phone, &model_says("proposed")).await;
    assert_eq!(kit.between(&anna, &boris, json!({})).await, NONE);
    kit.say(Some(&quay), "c1", "Company", json!({"name": "Quay Ltd"}), &tool("a")).await;
    assert_eq!(kit.between(&anna, &boris, json!({})).await, ["Anna - Quay Ltd - Boris"]);

    // Two that were merged link what each of them was linked to, by any of their ids.
    let (cleo, dock) = (kit.person("c1", "Cleo").await, kit.company("c1", "Quay Limited").await);
    kit.owns("c1", &cleo, &dock).await;
    assert_eq!(kit.between(&anna, &cleo, json!({})).await, NONE);
    let merge = kit.merge(&quay, &dock).await;
    let line = kit.between(&anna, &cleo, json!({})).await;
    assert_eq!(line.len(), 1, "{line:?}");
    assert_eq!(kit.between(&anna, &dock, json!({})).await.len(), 1);
    kit.undo(&merge).await;
    assert_eq!(kit.between(&anna, &cleo, json!({})).await, NONE);
    // A value stays with what was merged, and counts for what it was merged into.
    let other = kit.put("c1", "Person", json!({"name": "Boris B", "email": "b@mail.example"})).await;
    kit.say(Some(&cleo), "c1", "Person", json!({"email": "B@mail.example"}), &tool("a")).await;
    kit.merge(&boris, &other).await;
    assert_eq!(kit.between(&boris, &cleo, json!({})).await.len(), 1);
    assert_eq!(kit.between(&cleo, &boris, json!({})).await.len(), 1);
}

#[tokio::test]
async fn graph012_across_cases_where_a_strong_match_joins_them() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.person("c1", "Anna").await;
    let quay = json!({"name": "Quay", "leiCode": "529900T8BM49AURSDO55"});
    let here = kit.put("c1", "Company", quay.clone()).await;
    kit.owns("c1", &anna, &here).await;
    let boris = kit.person("c2", "Boris").await;
    let there = kit.put("c2", "Company", quay).await;
    kit.owns("c2", &boris, &there).await;

    let body = json!({"from": {"ids": [anna]}, "to": {"ids": [boris]}});
    let answer = kit.chains(body.clone()).await;
    assert_eq!(lines(&answer), ["Anna - Quay - Quay - Boris"]);
    let link = &answer["chains"][0]["links"][1][0];
    assert_eq!((&link["kind"], &link["label"]), (&json!("same"), &json!("same strong identifier")));
    assert_eq!((&link["first_seen"], &link["sources"]), (&Value::Null, &json!([])));
    assert_eq!(answer["chains"][0]["things"][2]["case"]["title"], "Rooftop video");
    assert_eq!(kit.between(&anna, &boris, json!({"across": false})).await, NONE);

    // A scope keeps a search out of the other cases, whatever it says.
    let query: Chains = serde_json::from_value(body).unwrap();
    let mut tx = run::begin(&kit.db).await.unwrap();
    let scope = Some(vec!["c1".to_owned()]);
    let found = chains::chains(&mut tx, &query, &[], scope.clone()).await.unwrap();
    assert_eq!((found.chains.len(), found.from, found.to), (0, 1, 0));
    let near = json!({"from": {"ids": [anna]}, "to": {"find": {"where": []}}, "avoid": {"ids": [here]}});
    let query: Chains = serde_json::from_value(near).unwrap();
    let found = chains::chains(&mut tx, &query, &[], scope.clone()).await.unwrap();
    assert_eq!((found.to, found.chains.len()), (2, 1));
    let query: Connected = serde_json::from_value(json!({"set": {"find": {"where": []}}})).unwrap();
    let ranked = connected::connected(&mut tx, &query, 10, &[], scope).await.unwrap();
    assert_eq!((ranked.total, ranked.linked), (2, 2));
}

#[tokio::test]
async fn graph012_across_cases_the_operators_word_goes_before_the_match() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anna = kit.person("c1", "Anna").await;
    let quay = json!({"name": "Quay", "leiCode": "529900T8BM49AURSDO55"});
    let here = kit.put("c1", "Company", quay.clone()).await;
    kit.owns("c1", &anna, &here).await;
    let boris = kit.person("c2", "Boris").await;
    let there = kit.put("c2", "Company", quay).await;
    kit.owns("c2", &boris, &there).await;
    let say = async |a: &str, b: &str, same: bool| {
        let body = json!({"a": a, "b": b, "same": same});
        let (status, answer) = kit.call("POST", "/api/same-as", Some(&body)).await;
        assert!(status == 201 || status == 200, "{answer}");
    };

    let joined = ["Anna - Quay - Quay - Boris"];
    assert_eq!(kit.between(&anna, &boris, json!({})).await, joined);
    say(&here, &there, false).await;
    assert_eq!(kit.between(&anna, &boris, json!({})).await, NONE);
    say(&there, &here, true).await;
    let answer = kit.chains(json!({"from": {"ids": [anna]}, "to": {"ids": [boris]}})).await;
    assert_eq!(lines(&answer), joined);
    assert_eq!(answer["chains"][0]["links"][1][0]["label"], "stated by you");
    // Two that nothing matches.
    say(&boris, &anna, true).await;
    assert_eq!(kit.between(&anna, &boris, json!({})).await, ["Anna - Boris"]);
}

#[tokio::test]
async fn graph012_a_search_of_several_steps_runs_from_anything() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let (anna, boris, cleo) =
        (kit.person("c1", "Anna").await, kit.person("c1", "Boris").await, kit.person("c1", "Cleo").await);
    let (quay, dock) = (kit.company("c1", "Quay").await, kit.company("c1", "Dock").await);
    for (owner, asset) in [(&anna, &quay), (&boris, &quay), (&boris, &dock), (&cleo, &dock)] {
        kit.owns("c1", owner, asset).await;
    }
    // Who else owns what this person owns.
    let start = json!({"start": {"is": ["Person"]}});
    let own = json!({"find": {"where": [{"linked": {"by": ["Ownership"], "direction": "in", "to": start}}]}});
    let partners = json!({"find": {"where": [
        {"linked": {"by": ["Ownership"], "direction": "out", "to": own}},
        {"not": {"in": {"start": {}}}},
    ]}});
    let saved = kit.save(json!({"name": "Partners", "set": partners})).await;
    assert_eq!((&saved["starts_from"], &saved["set"]), (&json!(["Person"]), &partners));
    let saved = json!({"saved": saved["id"]});
    let from = |set: &Value, id: &str| json!({"run": {"set": set, "from": {"ids": [id]}}});
    assert_eq!(kit.found(from(&saved, &anna)).await, ["Boris"]);
    assert_eq!(kit.found(from(&saved, &boris)).await, ["Anna", "Cleo"]);
    // Without saving it, from a set, and twice in a row: partners of partners.
    assert_eq!(kit.found(from(&partners, &anna)).await, ["Boris"]);
    let both = json!({"run": {"set": saved, "from": {"ids": [anna, cleo]}}});
    assert_eq!(kit.found(both).await, ["Boris"]);
    let twice = json!({"run": {"set": saved, "from": from(&saved, &anna)}});
    assert_eq!(kit.found(twice.clone()).await, ["Anna", "Cleo"]);
    // Its answer is a set like any other, to count, to keep as a list and to search between.
    let counted = kit.counts(twice.clone(), json!([{"by": {"field": "type"}}])).await;
    assert_eq!(counted["total"], 2);
    let list = kit.save(json!({"name": "Now", "set": twice, "fixed": true})).await;
    assert_eq!((&list["size"], &list["starts_from"]), (&json!(2), &Value::Null));
    let answer = kit.chains(json!({"from": {"ids": [anna]}, "to": from(&saved, &anna)})).await;
    assert_eq!(lines(&answer), ["Anna - Quay - Boris"]);

    // A set made from one with an open start has one too, unless it fills it.
    let named = json!({"find": {"where": [{"in": saved}, {"value": {"props": ["name"], "is": ["Cleo"]}}]}});
    let open = kit.save(json!({"name": "Named", "set": named})).await;
    assert_eq!(open["starts_from"], json!(["Person"]));
    assert_eq!(kit.found(from(&json!({"saved": open["id"]}), &boris)).await, ["Cleo"]);
    let filled = kit.save(json!({"name": "Of Boris", "set": from(&saved, &boris)})).await;
    assert_eq!(filled["starts_from"], Value::Null);
    assert_eq!(kit.found(json!({"saved": filled["id"]})).await, ["Anna", "Cleo"]);
    let (_, all) = kit.call("GET", "/api/sets", None).await;
    let open = all["items"].as_array().unwrap().iter().filter(|set| !set["starts_from"].is_null()).count();
    assert_eq!(open, 2);

    // What can't be run says so.
    let explore = |set: Value| kit.refused("POST", "/api/explore", json!({"set": set}));
    let refused = explore(saved.clone()).await;
    assert_eq!(refused.len(), 1);
    assert!(refused[0].contains("say what the search starts from"), "{refused:?}");
    assert_eq!(
        explore(from(&saved, &quay)).await,
        ["set.run.from: this search starts from Person; Quay is Company"]
    );
    assert_eq!(
        explore(from(&json!({"find": {"where": []}}), &anna)).await,
        ["set.run.set: has no open start, so it can't be run from something"]
    );
    assert_eq!(
        explore(json!({"run": {"set": saved, "from": {"find": {"where": [{"type": {"is": ["Persn"]}}]}}}}))
            .await,
        ["set.run.from.find.where.0.type.is.0: no type is called Persn"]
    );
    let fixed = json!({"name": "x", "set": partners, "fixed": true});
    assert_eq!(kit.refused("POST", "/api/sets", fixed).await.len(), 2);
    let itself = json!({"set": {"run": {"set": saved, "from": saved}}});
    let uri = format!("/api/sets/{}", saved["saved"].as_str().unwrap());
    assert!(kit.refused("PATCH", &uri, itself).await[0].contains("can't be made from itself"));
}

#[tokio::test]
async fn graph012_the_most_connected_things_of_a_set() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let (anna, boris) = (kit.person("c1", "Anna").await, kit.person("c1", "Boris").await);
    kit.person("c1", "Cleo").await;
    let mut companies = Vec::new();
    for name in ["Quay", "Dock", "Pier"] {
        let company = kit.company("c1", name).await;
        kit.owns("c1", &anna, &company).await;
        companies.push(company);
    }
    kit.put("c1", "Directorship", json!({"director": anna, "organization": companies[0]})).await;
    kit.owns("c1", &boris, &companies[0]).await;
    kit.put("c1", "UserAccount", json!({"username": "bb", "owner": boris})).await;
    let proposed = kit.say(None, "c1", "Company", json!({"name": "Maybe"}), &model_says("proposed")).await;
    kit.owns("c1", &boris, &proposed).await;

    let people = json!({"find": {"where": [{"type": {"is": ["Person"]}}]}});
    let ranked = ["Anna 3/4: Ownership 3, Directorship 1", "Boris 2/2: Ownership 1, owner 1"];
    assert_eq!(kit.most(json!({"set": people})).await, ranked);
    assert_eq!(kit.most(json!({"set": people, "limit": 1})).await, ranked[..1]);
    let (_, answer) =
        kit.call("POST", "/api/explore/connected", Some(&json!({"set": people, "limit": 1}))).await;
    assert_eq!((&answer["total"], &answer["linked"]), (&json!(3), &json!(2)));
    assert_eq!(answer["items"][0]["by"][0]["label"], "Ownership");
    // By some links, one way, and to some things: what most of these people have to do with.
    let by = json!({"set": people, "by": ["owner"]});
    assert_eq!(kit.most(by).await, ["Boris 1/1: owner 1"]);
    let out = json!({"set": people, "direction": "out"});
    assert_eq!(kit.most(out).await[1], "Boris 1/1: Ownership 1");
    let common = json!({"set": {"find": {"where": []}}, "to": people, "limit": 1});
    assert_eq!(kit.most(common).await, ["Quay 2/3: Ownership 2, Directorship 1"]);
    assert_eq!(kit.most(json!({"set": {"ids": []}})).await, NONE);
}

#[tokio::test]
async fn graph012_what_a_question_gets_wrong() {
    let Some(db) = TestDatabase::migrated().await else { return };
    let kit = kit(&db).await;
    let anyone = json!({"ids": []});
    let wrong = json!({
        "from": anyone, "max_links": 9, "longer": 3, "hub": 0, "limit": 101,
        "by": ["Owns"], "shared": ["phon", "owner", "notes"],
    });
    assert_eq!(
        kit.refused("POST", "/api/explore/chains", wrong).await,
        [
            "max_links: from 1 to 8",
            "longer: from 0 to 2",
            "hub: from 1 to 100000",
            "limit: from 1 to 100",
            "by.0: no type is called Owns",
            "shared.0: no property is called phon",
            "shared.1: the values of owner aren't compared",
            "shared.2: the values of notes aren't compared",
        ]
    );
    let wrong = json!({"from": anyone, "avoid": {"saved": "x"}});
    let refused = kit.refused("POST", "/api/explore/chains", wrong).await;
    assert_eq!(refused, ["avoid.saved: there is no such saved set"]);
    let wrong = json!({"set": anyone, "to": {"find": {"where": [{"case": ["c9"]}]}}, "by": ["Person"]});
    assert_eq!(
        kit.refused("POST", "/api/explore/connected", wrong).await,
        [
            "by.0: Person isn't a relationship; name one (Ownership), or a property that names an entity (owner)"
        ]
    );
}
