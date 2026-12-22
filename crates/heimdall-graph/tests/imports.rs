//! Imports as batches (GRAPH-010): the list, where each value stands in its file, and what undoing one
//! takes back and leaves.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

mod support;

use heimdall_ftm::model;
use heimdall_graph::imports::{self, Batch, Import, Load, Place, UndoReport};
use heimdall_graph::resolution::{decide_suggestion, list_suggestions, merge, split, undo_merge};
use heimdall_graph::service::{Origin, Source, WriteOptions, root_of, write_entity};
use heimdall_store::sqlx::{self, PgConnection};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use support::{Api, stream};

fn person(id: &str, props: Value) -> Value {
    json!({"id": id, "schema": "Person", "properties": props})
}

fn company(id: &str, props: Value) -> Value {
    json!({"id": id, "schema": "Company", "properties": props})
}

/// The call's answer, in a transaction of its own.
macro_rules! commit {
    ($api:expr, $conn:ident => $call:expr) => {{
        let mut tx = $api.runtime.begin().await.unwrap();
        let $conn = &mut *tx;
        let out = $call.await.unwrap();
        tx.commit().await.unwrap();
        out
    }};
}

/// What an adapter found.
fn adapter() -> Source {
    Source {
        origin: Origin::Adapter,
        actor: "adapter:a".to_owned(),
        adapter: Some("a".to_owned()),
        confidence: 0.9,
        ..Source::operator()
    }
}

/// Everything the case shows, except when: entities by the values they (with what is merged into them)
/// hold, a reference as what it leads to, the edges, and the open suggestions.
async fn shown(conn: &mut PgConnection, case_id: &str) -> Vec<String> {
    let entities: Vec<(String, String, String, Option<String>)> =
        sqlx::query_as("SELECT id, schema, caption, merged_into FROM graph.entity WHERE case_id = $1")
            .bind(case_id)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    let parent: BTreeMap<&str, &str> =
        entities.iter().filter_map(|e| Some((e.0.as_str(), e.3.as_deref()?))).collect();
    let root = |id: &str| {
        let mut id = id.to_owned();
        while let Some(up) = parent.get(id.as_str()) {
            id = (*up).to_owned();
        }
        id
    };
    let statements: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT entity_id, prop, prop_type, value, coalesce(adapter, origin) FROM graph.statement \
         WHERE case_id = $1 AND retracted_at IS NULL",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let mut held: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (id, prop, kind, value, by) in &statements {
        if kind != "entity" {
            held.entry(root(id)).or_default().insert(format!("{prop}={value} ({by})"));
        }
    }
    let name = |id: &str| format!("{:?}", held.get(&root(id)).cloned().unwrap_or_default());
    let mut out = Vec::new();
    for (id, schema, caption, _) in entities.iter().filter(|e| e.3.is_none()) {
        if statements.iter().any(|st| root(&st.0) == *id) {
            // Which of several names is the caption goes by when they were stated.
            assert!(!caption.is_empty());
            out.push(format!("{schema} {}", name(id)));
        }
    }
    // Two files that state one reference are two statements of it.
    let references: BTreeSet<(String, &str, String, &str)> = statements
        .iter()
        .filter(|(_, _, kind, _, _)| kind == "entity")
        .map(|(id, prop, _, value, by)| (root(id), prop.as_str(), root(value), by.as_str()))
        .collect();
    for (id, prop, value, by) in &references {
        out.push(format!("{} {prop} -> {} ({by})", name(id), name(value)));
    }
    let edges: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, schema, coalesce(prop, '') FROM graph.edge WHERE case_id = $1",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    for (from, to, schema, prop) in &edges {
        assert_eq!((from, to), (&root(from), &root(to)), "an edge ends at what shows");
        out.push(format!("edge {schema} {prop} {} -> {}", name(from), name(to)));
    }
    for s in list_suggestions(conn, case_id, 10_000).await.unwrap() {
        let mut pair = [name(&s.a.id), name(&s.b.id)];
        pair.sort();
        out.push(format!("suggestion {} {pair:?}", s.suggestion.reason));
    }
    out.sort();
    out
}

async fn captions(api: &Api, case_id: &str) -> Vec<String> {
    let out = api.exported(case_id, "").await;
    let mut out: Vec<String> = out.iter().map(|e| e["caption"].as_str().unwrap().to_owned()).collect();
    out.sort();
    out
}

async fn undo(api: &Api, import: &Value) -> Value {
    let uri = format!("/api/imports/{}/undo", import["id"].as_str().unwrap());
    let (status, text) = api.send("POST", &uri, None).await;
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

async fn get(api: &Api, uri: &str) -> Value {
    let (status, text) = api.send("GET", uri, None).await;
    assert_eq!(status, 200, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// Every place where a case counts or shows entities.
async fn sizes(api: &Api, case_id: &str) -> [usize; 4] {
    let list = get(api, &format!("/api/cases/{case_id}/entities")).await;
    let graph = get(api, &format!("/api/cases/{case_id}/graph")).await;
    let facets = get(api, &format!("/api/cases/{case_id}/graph/facets")).await;
    let schemata = facets["schemata"].as_object().unwrap().values().map(|n| n.as_u64().unwrap()).sum::<u64>();
    let len = |v: &Value| v.as_array().or_else(|| v["items"].as_array()).unwrap().len();
    [
        len(&list),
        graph["nodes"].as_array().unwrap().len(),
        usize::try_from(schemata).unwrap(),
        api.exported(case_id, "").await.len(),
    ]
}

#[tokio::test]
async fn graph010_every_import_is_listed_and_undone_in_one_step() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let first =
        stream(&[person("p", json!({"name": ["Ada Example"]})), json!({"id": "x", "schema": "Nonsense"})]);
    let first = api.import(&case, &first, Some("register")).await;
    let second = api.import(&case, &stream(&[person("q", json!({"name": ["Bob Example"]}))]), None).await;
    assert_eq!(first["problems"].as_array().unwrap().len(), 1);

    let list = get(&api, &format!("/api/cases/{case}/imports")).await;
    let items = list["items"].as_array().unwrap();
    let ids: Vec<&Value> = items.iter().map(|i| &i["id"]).collect();
    assert_eq!(ids, [&second["id"], &first["id"]], "newest first");
    let mut listed = first.clone();
    listed.as_object_mut().unwrap().remove("problems");
    assert_eq!(items[1], listed);
    assert_eq!(
        (&first["kind"], &first["source"], &first["created"]),
        (&json!("ftm"), &json!("register"), &json!(1))
    );
    let uri = format!("/api/imports/{}", first["id"].as_str().unwrap());
    assert_eq!(get(&api, &uri).await, first);
    assert_eq!(sizes(&api, &case).await, [2, 2, 2, 2]);

    let undone = undo(&api, &first).await;
    assert_eq!(undone["undone"], json!({"retracted": 1, "kept": 0, "removed": 1, "unmerged": 0}));
    assert!(undone["undone_at"].is_string());
    assert_eq!(get(&api, &uri).await, undone);
    assert_eq!(sizes(&api, &case).await, [1, 1, 1, 1]);
    assert_eq!(captions(&api, &case).await, ["Bob Example"]);

    // Once is all; nothing else changed.
    let (status, text) = api.send("POST", &format!("{uri}/undo"), None).await;
    assert_eq!((status, text.contains("already undone")), (409, true), "{text}");
    assert_eq!(get(&api, &uri).await, undone);
    for (method, uri) in
        [("GET", "/api/imports/nope"), ("POST", "/api/imports/nope/undo"), ("GET", "/api/cases/nope/imports")]
    {
        assert_eq!(api.send(method, uri, None).await.0, 404, "{uri}");
    }
    let audit: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, details FROM core.audit_log WHERE action LIKE 'graph.import%' ORDER BY id",
    )
    .fetch_all(&mut *api.owner.acquire().await.unwrap())
    .await
    .unwrap();
    let actions: Vec<&str> = audit.iter().map(|(action, _)| action.as_str()).collect();
    assert_eq!(actions, ["graph.import", "graph.import", "graph.import_undo"]);
    assert_eq!((&audit[2].1["import_id"], &audit[2].1["retracted"]), (&first["id"], &json!(1)));
    api.drop().await;
}

#[tokio::test]
async fn graph010_a_value_leads_to_its_place_in_the_file() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    // Line 2 is empty; the person is spread over lines 1 and 3, and line 3 repeats the name.
    let text = format!(
        "{}\n\n{}\n",
        person("p", json!({"name": ["Ada Example"], "country": ["gb"]})),
        person("p", json!({"name": ["Ada Example", " Ada  Lovelace "], "email": ["Ada@Example.com"]})),
    );
    let import = api.import(&case, &text, None).await;
    let list = get(&api, &format!("/api/cases/{case}/entities")).await;
    let entity =
        list.as_array().or_else(|| list["items"].as_array()).unwrap()[0]["id"].as_str().unwrap().to_owned();
    api.write(&case, "Person", &[("name", "Someone Else")], Source::operator()).await;
    let detail = get(&api, &format!("/api/entities/{entity}")).await;
    let places: BTreeMap<&str, &Value> = detail["statements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|st| (st["value"].as_str().unwrap(), &st["imports"]))
        .collect();
    let at = |line: u32| json!([{"import_id": import["id"], "sheet": null, "line": line}]);
    let expected = [("Ada Example", at(1)), ("Ada Lovelace", at(3)), ("gb", at(1))];
    for (value, place) in expected {
        assert_eq!(places[value], &place, "{value}");
    }
    let email = places.iter().find(|(value, _)| value.contains('@')).unwrap();
    assert_eq!(**email.1, at(3));
    api.drop().await;
}

/// Sheet, id, row, schema and values.
type Row<'a> = (&'a str, &'a str, u32, &'a str, &'a [(&'a str, &'a str)]);

/// A spreadsheet's rows, as card Q1b will give them.
async fn load_rows(api: &Api, case_id: &str, sha256: &str, rows: &[Row<'_>]) -> Import {
    let mut batch = Batch::new();
    for (sheet, id, line, schema, props) in rows {
        batch.count_line();
        let place = Place { sheet: Some((*sheet).into()), line: *line };
        let props = props.iter().map(|(p, v)| ((*p).to_owned(), vec![(*v).to_owned()])).collect();
        batch.add((*id).to_owned(), model().get(schema).unwrap(), &place, props).unwrap();
    }
    let what = Load { kind: "sheet", evidence_sha256: sha256, source: None };
    commit!(api, conn => imports::load(conn, case_id, batch, what))
}

#[tokio::test]
async fn graph010_a_sheet_loaded_again_under_other_columns_becomes_what_it_says_now() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let sha256 = api.evidence(&case, "a workbook").await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let wrong = load_rows(&api, &case, &sha256, &[("People", "1", 2, "Person", &[("name", "Acme")])]).await;
    let origins = imports::origins(&mut conn, &all_statements(&api, &case).await).await.unwrap();
    let origin = &origins.values().next().unwrap()[0];
    assert_eq!((origin.sheet.as_deref(), origin.line), (Some("People"), 2));
    commit!(api, conn => imports::undo(conn, &wrong.id, "operator"));
    let right = load_rows(&api, &case, &sha256, &[("People", "1", 2, "Vessel", &[("name", "Acme")])]).await;
    assert_eq!((right.report.created, right.report.problems_total), (1, 0));
    assert_eq!(shown(&mut conn, &case).await, [r#"Vessel {"name=Acme (operator)"}"#]);
    assert_eq!(imports::list(&mut conn, &case).await.unwrap().len(), 2);
    drop(conn);
    api.drop().await;
}

async fn all_statements(api: &Api, case_id: &str) -> Vec<i64> {
    let mut conn = api.owner.acquire().await.unwrap();
    sqlx::query_scalar(
        "SELECT id FROM graph.statement WHERE case_id = $1 AND retracted_at IS NULL ORDER BY id",
    )
    .bind(case_id)
    .fetch_all(&mut *conn)
    .await
    .unwrap()
}

#[tokio::test]
async fn graph010_what_something_else_states_too_stays() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let ada = person("p", json!({"name": ["Ada Example"], "country": ["gb"], "birthDate": ["1970-01-02"]}));
    let text = stream(&[ada, person("q", json!({"name": ["Bob Example"]}))]);
    let first = api.import(&case, &text, None).await;
    let sha256 = first["evidence_sha256"].as_str().unwrap().to_owned();
    // The same file again: nothing new, but both state it.
    let (status, second) = api.try_import(&case, &sha256, None).await;
    assert_eq!((status, &second["statements"], &second["unchanged"]), (200, &json!(0), &json!(2)));
    let undone = undo(&api, &first).await;
    assert_eq!(undone["undone"], json!({"retracted": 0, "kept": 4, "removed": 0, "unmerged": 0}));
    assert_eq!(sizes(&api, &case).await, [2, 2, 2, 2]);

    // The operator states one of its values from the same file, and another without it; an adapter
    // finds a third.
    let mut conn = api.runtime.acquire().await.unwrap();
    let entity: String =
        sqlx::query_scalar("SELECT entity_id FROM graph.statement WHERE value = 'Ada Example' LIMIT 1")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let from_file = Source { evidence_sha256: Some(sha256.clone()), ..Source::operator() };
    for (prop, value, source) in [("name", "Ada Example", from_file), ("country", "gb", adapter())] {
        let props = [(prop, [value])].into_iter().collect();
        let options = WriteOptions { entity_id: Some(entity.clone()), ..WriteOptions::default() };
        commit!(api, conn => write_entity(conn, &case, "Person", &props, &source, options));
    }
    let undone = undo(&api, &second).await;
    assert_eq!(undone["undone"], json!({"retracted": 3, "kept": 1, "removed": 1, "unmerged": 0}));
    assert_eq!(
        shown(&mut conn, &case).await,
        [r#"Person {"country=gb (a)", "name=Ada Example (operator)"}"#]
    );
    // A third load brings back what the undo took, and finds what stayed.
    let (_, third) = api.try_import(&case, &sha256, None).await;
    assert_eq!(
        (&third["statements"], &third["created"], &third["updated"]),
        (&json!(3), &json!(1), &json!(1))
    );
    undo(&api, &third).await;
    assert_eq!(
        shown(&mut conn, &case).await,
        [r#"Person {"country=gb (a)", "name=Ada Example (operator)"}"#]
    );
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_merges_an_import_caused_come_apart_and_the_others_stay() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let write =
        async |schema: &'static str, props: &[(&str, &str)]| api.write(&case, schema, props, adapter()).await;
    // Two companies, one that a mailbox makes one with its register entry, and two people.
    write("Company", &[("name", "North"), ("email", "north@example.com")]).await;
    write("Company", &[("name", "South"), ("email", "south@example.com")]).await;
    write("Company", &[("name", "East"), ("email", "east@example.com")]).await;
    write(
        "Company",
        &[("name", "East Ltd"), ("email", "east@example.com"), ("leiCode", "5493001KJTIIGC8Y1R12")],
    )
    .await;
    let ada = write("Person", &[("name", "Ada Example")]).await;
    let ida = write("Person", &[("name", "Ida Example")]).await;
    let mut conn = api.runtime.acquire().await.unwrap();
    commit!(api, conn => merge(conn, &ada, &ida, "operator", "merged by the operator", None));
    let before = shown(&mut conn, &case).await;
    assert_eq!(before.len(), 4);

    // The file says that North and South share two mailboxes, and has a third entity for East.
    let text = stream(&[
        company("b", json!({"name": ["Both"], "email": ["north@example.com", "south@example.com"]})),
        company("e", json!({"name": ["East again"], "email": ["east@example.com"]})),
        person("i", json!({"name": ["Ida Example"], "birthDate": ["1970-01-02"]})),
        json!({"id": "o", "schema": "Ownership", "properties": {"owner": ["i"], "asset": ["b"]}}),
    ]);
    let import = api.import(&case, &text, None).await;
    assert_eq!(import["merged"], json!(3));
    assert_eq!(sizes(&api, &case).await[0], 5);
    let undone = undo(&api, &import).await;
    assert_eq!(undone["undone"]["unmerged"], json!(3), "{undone}");
    assert_eq!(shown(&mut conn, &case).await, before);
    // The same way again: the undo keeps nothing apart.
    let (_, again) = api.try_import(&case, import["evidence_sha256"].as_str().unwrap(), None).await;
    assert_eq!(again["merged"], json!(3));
    let kept_apart: i64 =
        sqlx::query_scalar("SELECT count(*) FROM graph.merge_suggestion WHERE status <> 'open'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(kept_apart, 0);
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.audit_log WHERE action = 'entity.merge_undo' AND details->>'import_id' = $1",
    )
    .bind(import["id"].as_str().unwrap())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(audited, 3);
    drop(conn);
    api.drop().await;
}

/// GRAPH-003: a company known by its LEI in one place and by its register number in another is one as
/// long as something says which number belongs to which LEI.
#[tokio::test]
async fn graph010_companies_an_import_joined_by_register_number_come_apart() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let write = async |props: &[(&str, &str)]| api.write(&case, "Company", props, adapter()).await;
    let (lei, other_lei) = ("529900T8BM49AURSDO55", "213800LH1BZH3DI6G760");
    write(&[("name", "Harbour by LEI"), ("leiCode", lei)]).await;
    write(&[("name", "Harbour by number"), ("jurisdiction", "gb"), ("registrationNumber", "01234567")]).await;
    // One that needs no import: its register entry has both.
    write(&[("name", "Quay by number"), ("jurisdiction", "gb"), ("registrationNumber", "07654321")]).await;
    let both = [("leiCode", other_lei), ("jurisdiction", "gb"), ("registrationNumber", "07 654 321")];
    write(&both).await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let before = shown(&mut conn, &case).await;
    assert_eq!(before.len(), 3, "{before:#?}");

    let entry = |id: &str, lei: &str, place: &str, number: &str| {
        let props =
            json!({"name": [id], "leiCode": [lei], "jurisdiction": [place], "registrationNumber": [number]});
        company(id, props)
    };
    let text = stream(&[
        entry("Harbour", lei, "gb", "01 234 567"),
        entry("Quay", other_lei, "gb", "07654321"),
        // Another company filed under the number of the first, and one with the number of a German court.
        entry("Not Harbour", "5493001KJTIIGC8Y1R12", "gb", "01234567"),
        entry("Hafen", "INR2EJN1ERAN0W5ZP974", "de", "HRB 1234"),
        company(
            "Berg",
            json!({"name": ["Berg"], "jurisdiction": ["de"], "registrationNumber": ["HRB 1234"]}),
        ),
    ]);
    let import = api.import(&case, &text, None).await;
    let held = shown(&mut conn, &case).await;
    assert_eq!(held.len(), 5, "{held:#?}");
    let harbour = held.iter().find(|e| e.contains("Harbour by LEI")).unwrap();
    assert!(harbour.contains("Harbour by number") && !harbour.contains("Not Harbour"), "{harbour}");

    undo(&api, &import).await;
    assert_eq!(shown(&mut conn, &case).await, before);
    drop(conn);
    api.drop().await;
}

/// INV-003: a shared avatar suggests, and only for as long as something says it is shared.
#[tokio::test]
async fn graph010_an_avatar_link_suggests_until_its_import_is_undone() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let account = |service: &str| {
        let props = json!({"username": ["example"], "service": [service]});
        json!({"id": service, "schema": "UserAccount", "properties": props})
    };
    let link = |a: &str, b: &str| {
        let props = json!({"subject": [a], "object": [b], "phashDistance": ["2"]});
        json!({"id": format!("{a}-{b}"), "schema": "HdSameAvatar", "properties": props})
    };
    let accounts = [account("one"), account("two"), account("three")];
    let load = async |more: &[Value]| {
        let import = api.import(&case, &stream(&[&accounts[..], more].concat()), Some("files")).await;
        (import["suggested"].clone(), import)
    };
    assert_eq!(load(&[]).await.0, json!(0));
    let (suggested, first) = load(&[link("one", "two"), link("three", "two")]).await;
    assert_eq!(suggested, json!(2));
    let (_, second) = load(&[link("two", "one")]).await;

    let open = async |conn: &mut PgConnection| {
        let open = list_suggestions(conn, &case, 10).await.unwrap();
        open.iter().map(|s| (s.suggestion.reason.clone(), s.suggestion.score)).collect::<Vec<_>>()
    };
    let same_avatar = ("same avatar".to_owned(), 0.6);
    assert_eq!(open(&mut conn).await, vec![same_avatar.clone(); 2]);
    undo(&api, &first).await;
    assert_eq!(open(&mut conn).await, [same_avatar]);
    undo(&api, &second).await;
    assert_eq!(open(&mut conn).await, []);
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_a_merge_the_operator_made_stays() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let ada = api.write(&case, "Person", &[("name", "Ada Example")], adapter()).await;
    let text =
        stream(&[person("a", json!({"name": ["A. Example"]})), person("b", json!({"name": ["B. Example"]}))]);
    let import = api.import(&case, &text, None).await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM graph.entity WHERE caption LIKE '_. Example' ORDER BY caption")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    // The operator says that Ada is the file's A, and that what the file calls B is someone they know.
    commit!(api, conn => merge(conn, &ids[0], &ada, "operator", "merged by the operator", None));
    let props = [("position", ["Director"])].into_iter().collect();
    let options = WriteOptions { entity_id: Some(ids[1].clone()), ..WriteOptions::default() };
    commit!(api, conn => write_entity(conn, &case, "Person", &props, &Source::operator(), options));
    let undone = undo(&api, &import).await;
    assert_eq!(undone["undone"], json!({"retracted": 2, "kept": 0, "removed": 1, "unmerged": 0}));
    // Ada still shows, under the entity they merged Ada into, and so does what they added to B.
    let expected = [r#"Person {"name=Ada Example (a)"}"#, r#"Person {"position=Director (operator)"}"#];
    assert_eq!(shown(&mut conn, &case).await, expected);
    assert!(captions(&api, &case).await.contains(&"Ada Example".to_owned()));
    let graph = get(&api, &format!("/api/cases/{case}/graph")).await;
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2, "{graph}");
    // Taking the operator's merge back leaves Ada, not the entity of the file.
    let merge_id: String =
        sqlx::query_scalar("SELECT id FROM graph.merge_log").fetch_one(&mut *conn).await.unwrap();
    commit!(api, conn => undo_merge(conn, &merge_id, "operator"));
    assert_eq!(shown(&mut conn, &case).await, expected);
    assert_eq!(sizes(&api, &case).await, [2, 2, 2, 2]);
    drop(conn);
    api.drop().await;
}

/// What the operator decides about an entity of the file, they decide about everything that shows under
/// it: what other sources had said about it by then.
#[tokio::test]
async fn graph010_a_decision_about_an_entity_of_the_import_goes_on_for_what_was_merged_into_it() {
    let Some(api) = Api::new().await else { return };
    let mut conn = api.runtime.acquire().await.unwrap();
    let root = async |conn: &mut PgConnection, value: &str, case: &str| -> String {
        let id: String = sqlx::query_scalar(
            "SELECT entity_id FROM graph.statement WHERE value = $1 AND case_id = $2 AND origin = 'operator' \
             AND retracted_at IS NULL",
        )
        .bind(value)
        .bind(case)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        root_of(conn, &id).await.unwrap()
    };
    let text = stream(&[
        company("n", json!({"name": ["North"], "email": ["north@example.com"]})),
        company("s", json!({"name": ["South"], "email": ["south@example.com", "later@example.com"]})),
    ]);
    let found = [
        [("name", "Same Ltd"), ("email", "north@example.com"), ("country", "gb")],
        [("name", "Same Ltd"), ("email", "south@example.com"), ("country", "gb")],
    ];
    let suggested = async |conn: &mut PgConnection, case: &str| {
        list_suggestions(conn, case, 10)
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.suggestion.id)
            .collect::<Vec<_>>()
    };

    // The file is older, so what the adapter finds is merged into its entities, and those are what the
    // operator says are one.
    let case = api.case().await;
    let import = api.import(&case, &text, None).await;
    for company in &found {
        api.write(&case, "Company", company, adapter()).await;
    }
    let (north, south) = (root(&mut conn, "North", &case).await, root(&mut conn, "South", &case).await);
    commit!(api, conn => merge(conn, &north, &south, "operator", "merged by the operator", None));
    // Merged into it only after that, because of the file alone, so the operator said nothing about it.
    api.write(&case, "Organization", &[("name", "Later"), ("email", "later@example.com")], adapter()).await;
    assert_eq!(sizes(&api, &case).await[0], 1);
    undo(&api, &import).await;
    let expected = [
        r#"Company {"country=gb (a)", "email=north@example.com (a)", "email=south@example.com (a)", "name=Same Ltd (a)"}"#,
        r#"Organization {"email=later@example.com (a)", "name=Later (a)"}"#,
    ];
    assert_eq!(shown(&mut conn, &case).await, expected);

    // Or that they differ.
    let case = api.case().await;
    let import = api.import(&case, &text, Some("other")).await;
    for company in &found {
        api.write(&case, "Company", company, adapter()).await;
    }
    let open = suggested(&mut conn, &case).await;
    assert_eq!(open.len(), 1);
    commit!(api, conn => decide_suggestion(conn, &case, &open[0], false, "operator"));
    undo(&api, &import).await;
    assert_eq!(sizes(&api, &case).await[0], 2);
    assert_eq!(suggested(&mut conn, &case).await, Vec::<String>::new());
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_values_split_off_and_suggestions_go_with_the_import() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let ada = [("name", "Ada Example"), ("country", "gb"), ("phone", "+442079460000")];
    api.write(&case, "Person", &ada, adapter()).await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let before = shown(&mut conn, &case).await;
    let text = stream(&[
        person("a", json!({"name": ["Ada Example"], "country": ["gb"], "position": ["Director"]})),
        person("b", json!({"name": ["Bob Example"], "phone": ["+44 20 7946 0000"]})),
    ]);
    let import = api.import(&case, &text, None).await;
    assert_eq!(import["suggested"], json!(2));
    let (id, director): (String, i64) =
        sqlx::query_as("SELECT entity_id, id FROM graph.statement WHERE value = 'Director'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let new = commit!(api, conn => split(conn, &id, &[director], "operator"));
    assert_eq!(new.schema, "Person");
    let undone = undo(&api, &import).await;
    assert_eq!(undone["undone"]["removed"], json!(3), "{undone}");
    assert_eq!(shown(&mut conn, &case).await, before);
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_a_reference_to_what_only_the_import_stated_leads_to_what_it_was_one_with() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    // The file's company is older, so what the adapter finds is merged into it.
    let import = api
        .import(&case, &stream(&[company("c", json!({"name": ["Acme"], "email": ["a@example.com"]}))]), None)
        .await;
    let mut conn = api.runtime.acquire().await.unwrap();
    let theirs: String =
        sqlx::query_scalar("SELECT id FROM graph.entity").fetch_one(&mut *conn).await.unwrap();
    api.write(&case, "Company", &[("name", "Acme Ltd"), ("email", "a@example.com")], adapter()).await;
    let ada = api.write(&case, "Person", &[("name", "Ada Example")], adapter()).await;
    api.write(&case, "Ownership", &[("owner", &ada), ("asset", &theirs)], adapter()).await;
    undo(&api, &import).await;
    let acme = r#"{"email=a@example.com (a)", "name=Acme Ltd (a)"}"#;
    let expected = [
        format!("Company {acme}"),
        r#"Ownership {}"#.to_owned(),
        r#"Person {"name=Ada Example (a)"}"#.to_owned(),
        format!(r#"edge Ownership  {{"name=Ada Example (a)"}} -> {acme}"#),
        format!("{{}} asset -> {acme} (a)"),
        r#"{} owner -> {"name=Ada Example (a)"} (a)"#.to_owned(),
    ];
    let mut now = shown(&mut conn, &case).await;
    now.iter_mut().for_each(|line| *line = line.replace("edge Ownership owner ", "edge Ownership  "));
    let mut expected = expected.to_vec();
    expected.sort();
    now.sort();
    assert_eq!(now, expected);
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_one_name_on_many_rows_suggests_nothing() {
    let Some(api) = Api::new().await else { return };
    let case = api.case().await;
    let same = |name: &'static str, n: usize| {
        (0..n).map(move |i| person(&format!("{name}{i}"), json!({"name": [name], "country": ["gb"]})))
    };
    let rows: Vec<Value> = same("Unknown Person", 51).chain(same("Ada Example", 3)).collect();
    let import = api.import(&case, &stream(&rows), None).await;
    assert_eq!((&import["suggested"], &import["merged"]), (&json!(3), &json!(0)));
    // 48 groups of 10 are 2,160 pairs, more than anybody goes through.
    let case = api.case().await;
    let rows: Vec<Value> = (0..480)
        .map(|i| {
            person(&i.to_string(), json!({"name": [format!("Person Number {}", i % 48)], "country": ["gb"]}))
        })
        .collect();
    let import = api.import(&case, &stream(&rows), None).await;
    assert_eq!((&import["suggested"], &import["suggestions_left_out"]), (&json!(2000), &json!(160)));
    api.drop().await;
}

// Random cases

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// A made-up entity: one of a few things, seen from one of several files. Values of one thing never
/// contradict each other, so that what is one doesn't depend on the order it was stated in.
fn random_entity(rng: &mut Rng, id: &str) -> Value {
    let thing = rng.below(11);
    let mut props = serde_json::Map::new();
    if thing >= 8 {
        let account = json!({"username": ["example"], "service": [format!("site {thing}")], "notes": [id]});
        return json!({"id": id, "schema": "UserAccount", "properties": account});
    }
    if thing < 5 {
        const LEI: [&str; 5] = [
            "5493001KJTIIGC8Y1R12",
            "213800WSGIIZCXF1P572",
            "529900T8BM49AURSDO55",
            "HWUPKR0MPOU8FGXBT394",
            "INR2EJN1ERAN0W5ZP974",
        ];
        let known_by_lei = rng.chance(30);
        // In a national register a number names one company, with or without its LEI.
        if thing.is_multiple_of(2) && (known_by_lei || rng.chance(30)) {
            let number = [format!("0044579{thing}"), format!("00 445 79{thing}")];
            props.insert("registrationNumber".into(), json!([number[usize::from(rng.chance(50))]]));
        }
        if known_by_lei {
            props.insert("leiCode".into(), json!([LEI[usize::try_from(thing).unwrap()]]));
        }
        for n in 0..3 {
            if rng.chance(30) {
                props
                    .entry("email")
                    .or_insert(json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(json!(format!("t{thing}.{n}@example.com")));
            }
        }
        props.insert("jurisdiction".into(), json!([if thing.is_multiple_of(2) { "gb" } else { "de" }]));
    } else if rng.chance(40) {
        props.insert("phone".into(), json!([format!("+4420794600{thing}0")]));
    }
    if rng.chance(70) {
        props.insert("name".into(), json!([format!("Thing {}", rng.below(4))]));
    }
    props.insert("notes".into(), json!([format!("{id} {}", rng.below(3))]));
    let schema = if thing >= 5 {
        "Person"
    } else {
        ["Company", "Organization", "LegalEntity"][usize::try_from(rng.below(3)).unwrap()]
    };
    json!({"id": id, "schema": schema, "properties": props})
}

/// A file with entities of its own, some shared with other files of the same source, and links between
/// those of its own.
fn random_file(rng: &mut Rng, name: &str) -> Vec<Value> {
    let mut out: Vec<Value> = (0..=rng.below(9)).map(|i| random_entity(rng, &format!("{name}{i}"))).collect();
    let n = u64::try_from(out.len()).unwrap();
    for i in 0..rng.below(4) {
        let (owner, asset) = (format!("{name}{}", rng.below(n)), format!("{name}{}", rng.below(n)));
        if owner != asset {
            // A role of its own: whether two links of one role are one depends on whether their ends were
            // one when they were written.
            let props = json!({"subject": [owner], "object": [asset], "role": [format!("role {i}")]});
            out.push(json!({"id": format!("{name}link{i}"), "schema": "UnknownLink", "properties": props}));
        }
    }
    let accounts: Vec<Value> =
        out.iter().filter(|e| e["schema"] == "UserAccount").map(|e| e["id"].clone()).collect();
    for (i, pair) in accounts.windows(2).enumerate().filter(|_| rng.chance(80)) {
        out.push(json!({"id": format!("{name}avatar{i}"), "schema": "HdSameAvatar", "properties": {"subject": [pair[0]], "object": [pair[1]], "phashDistance": ["2"]}}));
    }
    out
}

async fn load_file(api: &Api, case: &str, file: &[Value]) -> Import {
    // Evidence is one item for each case, so the same text can be loaded in several.
    let text = stream(file);
    let sha256 = heimdall_core::canonical::sha256_hex(&text);
    let known: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM evidence.item WHERE sha256 = $1 AND case_id = $2")
            .bind(&sha256)
            .bind(case)
            .fetch_optional(&mut *api.owner.acquire().await.unwrap())
            .await
            .unwrap();
    if known.is_none() {
        api.evidence(case, &text).await;
    }
    let batch = heimdall_graph::stream::read(text.as_bytes()).unwrap();
    let what = Load { kind: "ftm", evidence_sha256: &sha256, source: Some("files") };
    commit!(api, conn => imports::load(conn, case, batch, what))
}

/// The same through single writes, as adapters make them.
async fn write_file(api: &Api, case: &str, file: &[Value]) {
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let source = Source::operator();
    for e in file {
        let props = e["properties"].as_object().unwrap().iter();
        let props = props.map(|(p, values)| {
            let values = values.as_array().unwrap().iter().map(|v| v.as_str().unwrap());
            (
                p.as_str(),
                values.map(|v| ids.get(v).cloned().unwrap_or_else(|| v.to_owned())).collect::<Vec<_>>(),
            )
        });
        let props = props.collect();
        let schema = e["schema"].as_str().unwrap();
        let written =
            commit!(api, conn => write_entity(conn, case, schema, &props, &source, WriteOptions::default()));
        ids.insert(e["id"].as_str().unwrap().to_owned(), written.entity.id);
    }
}

const ROUNDS: u64 = 40;

#[tokio::test]
async fn graph010_an_undone_import_leaves_what_there_would_be_without_it() {
    let Some(api) = Api::new().await else { return };
    let mut conn = api.runtime.acquire().await.unwrap();
    let mut undone = UndoReport::default();
    for seed in 1001..=1000 + ROUNDS {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let files: Vec<Vec<Value>> =
            ["a", "b", "c", "d"].iter().map(|name| random_file(&mut rng, name)).collect();
        let (with, without) = (api.case().await, api.case().await);
        let out = usize::try_from(rng.below(3)).unwrap();
        let mut taken_back = None;
        for (n, file) in files.iter().enumerate() {
            let import = load_file(&api, &with, file).await;
            if n == out {
                taken_back = Some(import);
            } else {
                load_file(&api, &without, file).await;
            }
        }
        let import = commit!(api, conn => imports::undo(conn, &taken_back.unwrap().id, "operator"));
        let report = import.undone.unwrap();
        undone.unmerged += report.unmerged;
        undone.removed += report.removed;
        assert_eq!(
            shown(&mut conn, &with).await,
            shown(&mut conn, &without).await,
            "seed {seed}, file {out}"
        );
        // All of them, in any order, leave nothing.
        let mut rest = imports::list(&mut conn, &with).await.unwrap();
        rest.retain(|i| i.undone_at.is_none());
        while !rest.is_empty() {
            let next = rest.remove(usize::try_from(rng.below(u64::try_from(rest.len()).unwrap())).unwrap());
            commit!(api, conn => imports::undo(conn, &next.id, "operator"));
        }
        assert_eq!(shown(&mut conn, &with).await, Vec::<String>::new(), "seed {seed}");
        let merged: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM graph.entity WHERE case_id = $1 AND merged_into IS NOT NULL",
        )
        .bind(&with)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(merged, 0, "seed {seed}");
    }
    // The cases were worth looking at.
    assert!(undone.unmerged > 10 && undone.removed > 50, "{undone:?}");
    drop(conn);
    api.drop().await;
}

#[tokio::test]
async fn graph010_a_load_decides_as_single_writes_do() {
    let Some(api) = Api::new().await else { return };
    let mut conn = api.runtime.acquire().await.unwrap();
    let mut merged = 0;
    for seed in 5000..5000 + ROUNDS {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let files: Vec<Vec<Value>> = ["a", "b"].iter().map(|name| random_file(&mut rng, name)).collect();
        let (bulk, single) = (api.case().await, api.case().await);
        for file in &files {
            merged += load_file(&api, &bulk, file).await.report.merged;
            write_file(&api, &single, file).await;
        }
        assert_eq!(shown(&mut conn, &bulk).await, shown(&mut conn, &single).await, "seed {seed}");
    }
    assert!(merged > 10, "{merged}");
    drop(conn);
    api.drop().await;
}
