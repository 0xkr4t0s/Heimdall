//! `inv_company` (INV-005): inputs, names, parsing, and runs against scripted registers.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use heimdall_adapter_inv_company::names::{is_an_organisation, same_name, without_form};
use heimdall_adapter_inv_company::record::{Kind, Source};
use heimdall_adapter_inv_company::{CompanyInput, Lookup, adapter, companies_house, gleif, opencorporates};
use heimdall_adapter_sdk::testing::{EmittedEntity, FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, Registry, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const HARBOUR: &str = "TESTXX0000HARBOUR182";
const PARENT: &str = "TESTXX0000PARENT0119";
const ULTIMATE: &str = "TESTXX0000ULTIMAT106";
const CH_KEY: &str = "test-key-not-real";
const OC_TOKEN: &str = "test-token-not-real";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn parsed(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}

fn input(raw: Value) -> CompanyInput {
    CompanyInput::validate(&raw).unwrap()
}

fn lookup(query: &str, jurisdiction: Option<&str>) -> Lookup {
    input(json!({"query": query, "jurisdiction": jurisdiction})).lookup
}

/// The registers, all three behind one proxy.
fn registers(req: &SeenRequest) -> Reply {
    let target = req.target.split('?').next().unwrap_or_default();
    let path = target.split_once("//").and_then(|(_, rest)| rest.split_once('/')).map_or("", |(_, p)| p);
    let lei = |rest: &str| format!("api/v1/lei-records/{rest}");
    let name = match path {
        "search/companies" => "ch_search.json",
        "company/01234567" => "ch_profile.json",
        "company/01234567/officers" => "ch_officers.json",
        "company/01234567/persons-with-significant-control" => "ch_owners.json",
        "company/01234567/persons-with-significant-control-statements" => "ch_statements.json",
        "api/v1/lei-records" => "gleif_search.json",
        "v0.4/companies/search" => "oc_search.json",
        "v0.4/companies/us_de/5550001" => "oc_company.json",
        p if p == lei(HARBOUR) => "gleif_harbour.json",
        p if p == lei(PARENT) => "gleif_parent.json",
        p if p == lei(ULTIMATE) => "gleif_ultimate.json",
        p if p == lei(&format!("{HARBOUR}/direct-parent-relationship")) => "gleif_direct.json",
        p if p == lei(&format!("{HARBOUR}/ultimate-parent-relationship")) => {
            "gleif_ultimate_relationship.json"
        }
        p if p == lei(&format!("{HARBOUR}/direct-children")) => "gleif_children.json",
        p if p.ends_with("parent-reporting-exception") => "gleif_exception.json",
        _ => return Reply::status(404),
    };
    Reply::ok(fixture(name))
}

async fn serve(handler: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static) -> ScriptedServer {
    ScriptedServer::start(move |req| handler(req)).await.unwrap()
}

/// The real hosts over plain HTTP, so the scripted server can answer for them as the proxy.
fn context(server: &ScriptedServer, keys: &[(&str, &str)]) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    for (field, url) in [
        ("companies_house_endpoint", "http://api.company-information.service.gov.uk"),
        ("gleif_endpoint", "http://api.gleif.org/api/v1"),
        ("opencorporates_endpoint", "http://api.opencorporates.com/v0.4"),
    ] {
        config.insert(field.to_owned(), json!(url));
    }
    for (key, value) in keys {
        config.insert((*key).to_owned(), json!(value));
    }
    ctx.with_config(config).with_proxy_http(&server.url())
}

const UK_KEY: (&str, &str) = ("companies_house_api_key", CH_KEY);
const BOTH_KEYS: [(&str, &str); 2] = [UK_KEY, ("opencorporates_api_token", OC_TOKEN)];

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, input(raw)).await
}

fn entities(ctx: &FakeContext, schema: &str) -> Vec<EmittedEntity> {
    ctx.entities.lock().unwrap().values().filter(|e| e.schema == schema).cloned().collect()
}

/// The entity of a schema with this value of a property.
fn entity(ctx: &FakeContext, schema: &str, prop: &str, value: &str) -> EmittedEntity {
    let has = |e: &EmittedEntity| e.props.get(prop).is_some_and(|v| v.iter().any(|v| v == value));
    let mut found: Vec<EmittedEntity> = entities(ctx, schema).into_iter().filter(has).collect();
    assert_eq!(found.len(), 1, "{schema} with {prop} {value}: {found:#?}");
    found.remove(0)
}

fn values<'a>(entity: &'a EmittedEntity, prop: &str) -> Vec<&'a str> {
    entity.props.get(prop).map(|v| v.iter().map(String::as_str).collect()).unwrap_or_default()
}

/// The status of each register in the run's first result.
fn states(ctx: &FakeContext) -> Vec<String> {
    let results = ctx.results.lock().unwrap();
    results[0]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap().to_owned())
        .collect()
}

fn hosts(server: &ScriptedServer) -> BTreeSet<String> {
    let host = |target: &String| target.split('/').nth(2).unwrap_or_default().to_owned();
    server.targets().iter().map(host).collect()
}

// ---------- the input ----------

#[test]
fn inv005_the_query_is_read_as_an_lei_a_number_or_a_name() {
    let number = |j: &str, n: &str| Lookup::Number { jurisdiction: j.to_owned(), number: n.to_owned() };
    let name = |n: &str| Lookup::Name(n.to_owned());
    for (query, place, want) in [
        ("5299 00T8BM49AURSDO55", None, Lookup::Lei("529900T8BM49AURSDO55".to_owned())),
        ("lei:529900t8bm49aursdo55", None, Lookup::Lei("529900T8BM49AURSDO55".to_owned())),
        ("00445790", None, number("gb", "00445790")),
        ("445790", None, number("gb", "00445790")),
        ("sc 123456", Some("GB"), number("gb", "SC123456")),
        ("gb:OC300001", None, number("gb", "OC300001")),
        ("UK: 445790", None, number("gb", "00445790")),
        ("us_de:2927442", None, number("us-de", "2927442")),
        ("fr:552 100 554", None, number("fr", "552 100 554")),
        ("HRB 1234 B", Some("de"), number("de", "HRB 1234 B")),
        ("552100554", Some("fr"), number("fr", "552100554")),
        // Names: with digits, with a colon, with letters like a number's.
        ("HRB 1234 B", None, name("HRB 1234 B")),
        ("3M", Some("us"), name("3M")),
        ("Studio 2000", Some("de"), name("Studio 2000")),
        ("Project: Generation 5", None, name("Project: Generation 5")),
        ("xq:12345", None, name("xq:12345")),
        ("  Harbour   Trading ", None, name("Harbour Trading")),
    ] {
        assert_eq!(lookup(query, place), want, "{query} {place:?}");
    }
}

#[test]
fn inv005_every_register_of_a_country_or_territory_has_its_code() {
    use heimdall_adapter_inv_company::input::jurisdiction;
    for code in
        ["je", "gg", "im", "ky", "vg", "bm", "hk", "pr", "gi", "cw", "lu", "li", "mt", "cy", "ae", "pa"]
    {
        assert_eq!(jurisdiction(code).as_deref(), Some(code));
    }
    assert_eq!(jurisdiction("CA_ON").as_deref(), Some("ca-on"));
    assert_eq!(jurisdiction("UK").as_deref(), Some("gb"));
    for none in ["xq", "qz", "england", ""] {
        assert_eq!(jurisdiction(none), None, "{none}");
    }
}

#[test]
fn inv005_bad_inputs_are_refused_with_the_field_named() {
    for (raw, field) in [
        (json!({}), "query"),
        (json!({"query": " "}), "query"),
        (json!({"query": 5}), "query"),
        (json!({"query": "?"}), "query"),
        (json!({"query": "lei:529900T8BM49AURSDO56"}), "query"),
        (json!({"query": "gb:12"}), "query"),
        (json!({"query": "x".repeat(201)}), "query"),
        (json!({"query": "Harbour", "jurisdiction": "Narnia"}), "jurisdiction"),
        (json!({"query": "Harbour", "max_companies": 11}), "max_companies"),
        (json!({"query": "Harbour", "max_subsidiaries": -1}), "max_subsidiaries"),
        (json!({"query": "Harbour", "include_former": "perhaps"}), "include_former"),
    ] {
        let errors = CompanyInput::validate(&raw).unwrap_err();
        assert_eq!(errors.len(), 1, "{raw}: {errors:?}");
        assert_eq!(errors[0].loc, [field.into()], "{raw}");
    }
    assert!(CompanyInput::validate(&json!("Harbour")).is_err());
    let given = input(json!({"query": "Harbour", "jurisdiction": "us_DE", "max_results": "5"}));
    assert_eq!(input(given.dump().unwrap()), given);
    assert_eq!((given.jurisdiction.as_deref(), given.max_results), (Some("us-de"), 5));
}

#[test]
fn inv005_the_same_name_is_the_same_but_for_case_dots_and_legal_form() {
    for (a, b) in [
        ("BP", "BP P.L.C."),
        ("Acme Limited", "ACME LTD"),
        ("The Smith & Sons Company Limited", "smith and sons co. ltd."),
        ("Müller Gesellschaft mit beschränkter Haftung", "MÜLLER GMBH"),
        ("Ltd", "LTD"),
    ] {
        assert!(same_name(a, b), "{a} / {b}");
    }
    for (a, b) in
        [("Acme Ltd", "Acme plc"), ("Acme", "Acme Holdings Ltd"), ("Acme UK", "Acme"), ("Ltd", "Co")]
    {
        assert!(!same_name(a, b), "{a} / {b}");
    }
    for (name, want) in [
        ("Siemens AG", "Siemens"),
        ("J.P. Morgan S.A.", "J.P. Morgan"),
        ("Foo, Inc.", "Foo,"),
        ("Harbour Trading", "Harbour Trading"),
        ("Ltd", "Ltd"),
    ] {
        assert_eq!(without_form(name), want);
    }
    assert!(is_an_organisation("SAMPLE AGENTS LLC"));
    assert!(!is_an_organisation("João de Sa") && !is_an_organisation("ALEX SPECIMEN"));
}

// ---------- parsing ----------

#[test]
fn inv005_companies_house_officers_and_owners() {
    let (officers, total) = companies_house::officers(&parsed("ch_officers.json"), "01234567");
    assert_eq!((officers.len(), total), (4, 4));
    let jane = &officers[0].party;
    assert_eq!((jane.name.as_str(), jane.title.as_deref()), ("Jane Mary EXAMPLE", Some("Dr")));
    assert_eq!((jane.birth.as_deref(), jane.kind), (Some("1971-07"), Kind::Person));
    assert_eq!(jane.address.as_ref().unwrap().full, "1 Harbour Road, Exampleton, EX1 1AA, England");
    assert_eq!(officers[1].party.occupation, None);
    let nominee = &officers[2].party;
    assert_eq!((nominee.kind, nominee.number.as_deref()), (Kind::Company, Some("00445790")));
    assert_eq!(nominee.address.as_ref().unwrap().street.as_deref(), Some("Sample House, 9 Side Street"));

    let (owners, notes, total) = companies_house::owners(&parsed("ch_owners.json"), "01234567");
    assert_eq!((owners.len(), notes.len(), total), (3, 1, 4));
    assert_eq!(owners[0].party.name, "Jane Mary Example");
    assert_eq!(owners[0].percentage.as_deref(), Some("25-50"));
    assert_eq!(owners[0].control, ["ownership of shares 25 to 50 percent", "voting rights 25 to 50 percent"]);
    let holding = &owners[1].party;
    assert_eq!((holding.jurisdiction.as_deref(), holding.number.as_deref()), (Some("de"), Some("HRB 1234")));
    assert_eq!(owners[2].percentage, None);
    let overseas = json!({"items": [{"kind": "legal-person-beneficial-owner", "name": "State of X",
        "natures_of_control": ["ownership-of-shares-more-than-25-percent-registered-overseas-entity"]}]});
    let (owners, ..) = companies_house::owners(&overseas, "OE000001");
    assert_eq!((owners[0].percentage.as_deref(), owners[0].party.kind), (Some(">25"), Kind::Organisation));
}

#[test]
fn inv005_odd_answers_never_panic() {
    let odd = [
        json!(null),
        json!([]),
        json!({"items": 5, "data": 5, "results": 5}),
        json!({"items": [null, 5, {"name": 5}, {"name": "X", "officer_role": 1, "date_of_birth": {"year": "a"},
               "links": 3, "address": 7, "identification": 9, "natures_of_control": "x"}]}),
        json!({"data": [null, {"attributes": {}}, {"attributes": {"entity": 5, "lei": 5}}]}),
        json!({"data": {"attributes": {"relationship": {"endNode": 5, "periods": 7}, "reason": 5}}}),
        json!({"results": {"companies": [null, {"company": 5}], "company": {"name": "é", "company_number": "1",
               "jurisdiction_code": "de", "officers": [null, {"officer": {"name": "é", "start_date": "éééééé"}}]}}}),
    ];
    for raw in odd {
        let _ = companies_house::search(&raw);
        let _ = companies_house::profile(&raw);
        let _ = companies_house::officers(&raw, "1");
        let _ = companies_house::owners(&raw, "1");
        let _ = companies_house::statements(&raw);
        let _ = gleif::records(&raw);
        let _ = gleif::record(&raw);
        let _ = gleif::relationship(&raw, HARBOUR, gleif::Parent::Direct);
        let _ = gleif::exception(&raw, gleif::Parent::Ultimate);
        let _ = opencorporates::search(&raw);
        let _ = opencorporates::company(&raw);
    }
}

#[test]
fn inv005_an_lei_record() {
    let harbour = gleif::record(&parsed("gleif_harbour.json")["data"]).unwrap();
    assert_eq!((harbour.jurisdiction.as_deref(), harbour.number.as_deref()), (Some("gb"), Some("01234567")));
    assert_eq!(harbour.incorporated.as_deref(), Some("1999-02-03"));
    assert_eq!(harbour.previous_names, ["EXAMPLE QUAY LIMITED"]);
    assert_eq!(harbour.other_names, ["Harbour"]);
    assert_eq!(harbour.headquarters.unwrap().full, "Tower 4, Dock Lane, Exampleton, EX3 3CC, GB");
    let ultimate = gleif::record(&parsed("gleif_ultimate.json")["data"]).unwrap();
    assert_eq!(ultimate.status.as_deref(), Some("active (LEI lapsed)"));
    assert_eq!(ultimate.jurisdiction.as_deref(), Some("us-de"));
}

// ---------- runs ----------

#[tokio::test]
async fn inv005_a_name_opens_the_company_of_that_name_and_lists_the_others() {
    let server = serve(registers).await;
    let ctx = context(&server, &BOTH_KEYS);
    let summary = run(&ctx, json!({"query": "Harbour Trading Ltd"})).await.unwrap();
    // One company at Companies House and GLEIF; the GmbH, the LLP, the (EXAMPLETON) one and the Inc are not it.
    assert_eq!(states(&ctx), ["found", "found", "found"]);
    let results = ctx.results.lock().unwrap().clone();
    let companies: Vec<&Value> = results.iter().filter(|r| r.get("officers").is_some()).collect();
    assert_eq!(
        companies.iter().map(|c| c["source"].as_str().unwrap()).collect::<Vec<_>>(),
        ["gleif", "companies_house"]
    );
    let others: Vec<(&str, &str)> = results
        .iter()
        .filter(|r| r.get("sources").is_some() && r.get("read_as").is_none())
        .map(|r| (r["name"].as_str().unwrap(), r["query"].as_str().unwrap()))
        .collect();
    assert_eq!(
        others,
        [
            ("HARBOUR TRADING (EXAMPLETON) LTD", "gb:07654321"),
            ("HARBOUR TRADING LLP", "gb:OC300001"),
            ("Harbour Trading GmbH", "lei:TESTXX0000BERLIN0186"),
            ("HARBOUR TRADING, INC.", "us-de:5550001"),
        ]
    );
    assert_eq!(
        (summary.results, summary.evidence),
        (6, i64::try_from(ctx.captures.lock().unwrap().len()).unwrap())
    );
    assert!(
        summary.message.starts_with("2 company records: 4 officers, 5 owners, 1 subsidiary; 4 similar names"),
        "{}",
        summary.message
    );
}

#[tokio::test]
async fn inv005_officers_owners_and_addresses_go_into_the_graph() {
    let server = serve(registers).await;
    let ctx = context(&server, &[UK_KEY]);
    run(&ctx, json!({"query": "gb:01234567", "max_subsidiaries": 10})).await.unwrap();

    let company = entity(&ctx, "Company", "status", "active (active proposal to strike off)");
    assert_eq!(values(&company, "registrationNumber"), ["01234567"]);
    assert_eq!(values(&company, "jurisdiction"), ["gb"]);
    assert_eq!(values(&company, "previousName"), ["EXAMPLE QUAY LIMITED"]);
    assert_eq!(values(&company, "leiCode"), Vec::<&str>::new(), "Companies House's answer names no LEI");

    // Jane is a director, the secretary and an owner: one person, three links.
    let jane = entity(&ctx, "Person", "title", "Dr");
    assert_eq!(values(&jane, "birthDate"), ["1971-07"]);
    assert_eq!(values(&jane, "nationality"), ["gb"]);
    let roles: BTreeSet<String> = entities(&ctx, "Directorship")
        .iter()
        .filter(|d| values(d, "director") == [jane.id.as_str()])
        .flat_map(|d| values(d, "role").into_iter().map(str::to_owned).collect::<Vec<_>>())
        .collect();
    assert_eq!(roles, BTreeSet::from(["director".to_owned(), "secretary".to_owned()]));
    let share = entity(&ctx, "Ownership", "percentage", "25-50");
    assert_eq!(
        (values(&share, "owner"), values(&share, "asset")),
        (vec![jane.id.as_str()], vec![company.id.as_str()])
    );
    // Sam the officer and Sam the owner were born in different months: not joined.
    assert_eq!(entities(&ctx, "Person").len(), 3);
    let nominee = entity(&ctx, "Company", "registrationNumber", "00445790");
    assert_eq!(values(&nominee, "name"), ["SAMPLE NOMINEES LTD"]);

    // A German number names no one company, so it doesn't key one.
    let typed = entity(&ctx, "Company", "legalForm", "Gmbh");
    assert_eq!(
        (values(&typed, "idNumber"), values(&typed, "registrationNumber")),
        (vec!["HRB 1234"], vec![])
    );
    assert!(typed.id.starts_with("hd-r-"));
    // The office is one address, shared by the company, its officers and its owners.
    let office = entity(&ctx, "Address", "street", "1 Harbour Road");
    assert_eq!(values(&company, "addressEntity"), [office.id.as_str()]);
    assert_eq!(values(&jane, "addressEntity"), [office.id.as_str()]);

    // GLEIF: found by the number, both parents and a subsidiary.
    let by_lei = entity(&ctx, "Company", "leiCode", HARBOUR);
    assert_eq!(values(&by_lei, "registrationNumber"), ["01234567"]);
    let link = |kind: &str| {
        let own = entities(&ctx, "Ownership").into_iter().filter(|o| values(o, "ownershipType") == [kind]);
        own.filter(|o| values(o, "asset") == [by_lei.id.as_str()]).collect::<Vec<_>>()
    };
    assert_eq!(values(&link("direct")[0], "owner"), [entity(&ctx, "Company", "leiCode", PARENT).id.as_str()]);
    assert_eq!(values(&link("ultimate")[0], "startDate"), ["2019-03-04"]);
    let child = entity(&ctx, "Company", "registrationNumber", "552100554");
    assert_eq!(values(&child, "leiCode"), ["TESTXX0000CHILD00126"]);

    // Every statement cites the answer it was read from.
    let captures = ctx.captures.lock().unwrap().len();
    let emits = ctx.emits.lock().unwrap();
    assert!(emits.iter().all(|e| e.options.evidence.is_some() && e.options.record.is_some()));
    assert_eq!(captures, 10);
    let cited: BTreeSet<_> =
        emits.iter().map(|e| e.options.evidence.as_ref().unwrap().sha256.to_string()).collect();
    assert_eq!(cited.len(), 7, "the statements, and the parents' own records, are read and cited by none");
}

#[tokio::test]
async fn inv005_a_second_run_finds_the_same_entities() {
    let server = serve(registers).await;
    let ctx = context(&server, &BOTH_KEYS);
    for query in ["gb:01234567", "us-de:5550001"] {
        run(&ctx, json!({"query": query})).await.unwrap();
    }
    let ids = |ctx: &FakeContext| ctx.entities.lock().unwrap().keys().cloned().collect::<Vec<_>>();
    let first = ids(&ctx);
    for query in ["gb:01234567", "us-de:5550001"] {
        run(&ctx, json!({"query": query})).await.unwrap();
    }
    assert_eq!(ids(&ctx), first);
    assert!(first.iter().all(|id| !id.starts_with("hd-u-")));
}

#[tokio::test]
async fn inv005_former_officers_stay_in_the_result_when_left_out_of_the_graph() {
    let server = serve(registers).await;
    let ctx = context(&server, &[UK_KEY]);
    run(&ctx, json!({"query": "01234567", "include_former": false})).await.unwrap();
    assert!(entities(&ctx, "Person").iter().all(|p| values(p, "title") == ["Dr"]));
    let results = ctx.results.lock().unwrap();
    let uk = results.iter().find(|r| r["source"] == "companies_house").unwrap();
    assert_eq!(uk["officers"].as_array().unwrap().len(), 4);
    let notes: Vec<&str> = uk["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect();
    assert_eq!(
        notes,
        [
            "Post to the registered office is returned",
            "One owner's details are protected and not shown by the register",
            "Filed about its owners: psc details not confirmed (since 2018-02-01)",
        ]
    );
}

#[tokio::test]
async fn inv005_an_lei_leads_to_companies_house_and_the_keys_stay_in_headers() {
    let server = serve(registers).await;
    let ctx = context(&server, &BOTH_KEYS);
    run(&ctx, json!({"query": HARBOUR})).await.unwrap();
    assert_eq!(states(&ctx), ["found", "found", "not_asked"]);
    for req in server.requests() {
        assert!(!req.target.contains("not-real"), "{}", req.target);
        let uk = req.target.contains("company-information");
        // `test-key-not-real:` in base64.
        assert_eq!(req.header("authorization"), uk.then_some("Basic dGVzdC1rZXktbm90LXJlYWw6"));
    }
    let ctx = context(&server, &BOTH_KEYS);
    run(&ctx, json!({"query": "us_de:5550001"})).await.unwrap();
    let asked = server.requests();
    let oc = asked.iter().find(|r| r.target.contains("opencorporates")).unwrap();
    assert_eq!(oc.header("x-api-token"), Some(OC_TOKEN));
    for call in ctx.captures.lock().unwrap().iter() {
        assert!(!format!("{call:?}").contains("not-real"));
    }
    // A Delaware number is the state's own: kept, but no key.
    let company = entity(&ctx, "Company", "status", "Good Standing");
    assert_eq!(
        (values(&company, "idNumber"), values(&company, "registrationNumber")),
        (vec!["5550001"], vec![])
    );
    assert_eq!(values(&entity(&ctx, "LegalEntity", "name", "SAMPLE AGENTS LLC"), "name").len(), 1);
    assert_eq!(values(&entity(&ctx, "Ownership", "ownershipType", "direct"), "role"), ["controlling entity"]);
}

#[tokio::test]
async fn inv005_without_keys_only_gleif_is_asked_and_the_run_says_so() {
    let server = serve(registers).await;
    let ctx = context(&server, &[]);
    let summary = run(&ctx, json!({"query": "Harbour Trading"})).await.unwrap();
    assert_eq!(states(&ctx), ["not_asked", "found", "not_asked"]);
    assert_eq!(hosts(&server), BTreeSet::from(["api.gleif.org".to_owned()]));
    for setting in ["COMPANIES_HOUSE_API_KEY", "OPENCORPORATES_API_TOKEN"] {
        assert!(
            summary.message.contains(&format!("set HEIMDALL_ADAPTER__INV_COMPANY__{setting}")),
            "{}",
            summary.message
        );
    }
}

#[tokio::test]
async fn inv005_a_register_that_fails_leaves_the_others_answers() {
    let server =
        serve(
            |req| {
                if req.target.contains("company-information") { Reply::status(429) } else { registers(req) }
            },
        )
        .await;
    let ctx = context(&server, &[UK_KEY]);
    let summary = run(&ctx, json!({"query": HARBOUR})).await.unwrap();
    assert_eq!(states(&ctx), ["failed", "found", "not_asked"]);
    assert!(
        summary.message.contains("Companies House failed: Companies House: HTTP 429"),
        "{}",
        summary.message
    );

    // With no answer at all the run fails, before anything is given out, and is tried again.
    let ctx = context(&server, &[UK_KEY]);
    let err = run(&ctx, json!({"query": "gb:07654321", "max_subsidiaries": 0})).await;
    assert_eq!(err.unwrap_err().class, ErrorClass::RateLimited);
    assert!(ctx.results.lock().unwrap().is_empty() && ctx.emits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn inv005_a_company_is_kept_when_its_officers_cannot_be_read() {
    let server =
        serve(|req| if req.target.contains("/officers") { Reply::status(500) } else { registers(req) }).await;
    let ctx = context(&server, &[UK_KEY]);
    run(&ctx, json!({"query": "gb:01234567"})).await.unwrap();
    assert_eq!(states(&ctx), ["failed", "found", "not_asked"]);
    let results = ctx.results.lock().unwrap();
    let uk = results.iter().find(|r| r["source"] == "companies_house").unwrap();
    let last = uk["notes"].as_array().unwrap().last().unwrap().as_str().unwrap();
    assert_eq!(last, "Not everyone could be read: Companies House: HTTP 500");
}

#[tokio::test]
async fn inv005_a_refused_key_and_a_used_up_quota_are_named_not_retried() {
    let server = serve(|req| {
        if req.target.contains("opencorporates") {
            Reply::status(403)
        } else if req.target.contains("company-information") {
            Reply::status(401)
        } else {
            Reply::status(404)
        }
    })
    .await;
    for (query, says) in [("gb:01234567", "COMPANIES_HOUSE_API_KEY"), ("fr:552100554", "calls are used up")] {
        let ctx = context(&server, &BOTH_KEYS);
        let err = run(&ctx, json!({"query": query})).await.unwrap_err();
        assert_eq!(err.class, ErrorClass::NotConfigured, "{query}");
        assert!(err.message.contains(says) && !err.message.contains("not-real"), "{}", err.message);
    }
}

#[tokio::test]
async fn inv005_nothing_found_is_an_answer() {
    let server = serve(|_| Reply::status(404)).await;
    let ctx = context(&server, &BOTH_KEYS);
    let summary = run(&ctx, json!({"query": "gb:99999999"})).await.unwrap();
    assert_eq!((summary.results, summary.message.as_str()), (0, "No company found for 'gb:99999999'"));
    assert_eq!(states(&ctx), ["nothing", "nothing", "nothing"]);
}

#[tokio::test]
async fn inv005_long_lists_are_read_page_by_page_up_to_the_cap() {
    let server = serve(|req| {
        if !req.target.contains("/officers") {
            return registers(req);
        }
        let start: usize =
            req.query_pairs().iter().find(|(k, _)| k == "start_index").unwrap().1.parse().unwrap();
        let items: Vec<Value> = (start..start + 100)
            .map(|i| json!({"name": format!("N{i}, A"), "officer_role": "director",
                            "links": {"self": format!("/a/{i}"), "officer": {"appointments": format!("/o/{i}")}}}))
            .collect();
        Reply::ok(json!({"items": items, "total_results": 1000}).to_string())
    })
    .await;
    let ctx = context(&server, &[UK_KEY, ("max_officers", "200")]);
    run(&ctx, json!({"query": "gb:01234567"})).await.unwrap();
    let results = ctx.results.lock().unwrap();
    let uk = results.iter().find(|r| r["source"] == "companies_house").unwrap();
    assert_eq!(uk["officers"].as_array().unwrap().len(), 200);
    assert!(uk["notes"].as_array().unwrap().contains(&json!("Only 200 of 1000 officers were read")));
}

/// GLEIF doesn't sort by relevance, matches whole words and reads a comma as "or".
#[tokio::test]
async fn inv005_the_exact_name_is_found_on_any_page_of_gleifs_results() {
    let server = serve(|req| {
        let query = req.query_pairs();
        let given = |key: &str| query.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        if given("filter[entity.legalName]").is_none() {
            return registers(req);
        }
        let mut answer = parsed("gleif_search.json");
        if given("page[number]").as_deref() != Some("3") {
            answer["data"] = json!(vec![parsed("gleif_ultimate.json")["data"].clone(); 200]);
        }
        answer["meta"]["pagination"]["total"] = json!(1000);
        Reply::ok(answer.to_string())
    })
    .await;
    let ctx = context(&server, &[("max_search_pages", "3")]);
    let raw = json!({"query": "Harbour, Trading Limited", "max_results": 4, "max_subsidiaries": 0});
    let summary = run(&ctx, raw).await.unwrap();
    assert_eq!(values(&entity(&ctx, "Company", "leiCode", HARBOUR), "registrationNumber"), ["01234567"]);
    assert_eq!(summary.results, 2, "it, and the company the pages repeat");
    let says = "GLEIF read 402 of the 1000 companies with these words in their name";
    assert!(summary.message.contains(says), "{}", summary.message);
    let asked: Vec<(String, String)> = server.requests()[0].query_pairs();
    assert_eq!(asked[0], ("filter[entity.legalName]".to_owned(), "Harbour Trading".to_owned()));
}

#[tokio::test]
async fn inv005_a_name_in_germany_is_not_looked_for_in_delaware() {
    let server = serve(|req| {
        let mut answer = parsed("gleif_search.json");
        answer["data"].as_array_mut().unwrap().push(parsed("gleif_ultimate.json")["data"].clone());
        if req.query_pairs().is_empty() { registers(req) } else { Reply::ok(answer.to_string()) }
    })
    .await;
    for (place, want) in [("de", "Harbour Trading GmbH"), ("us", "Example Group, Inc.")] {
        let ctx = context(&server, &[]);
        run(&ctx, json!({"query": "Nothing Alike", "jurisdiction": place})).await.unwrap();
        let results = ctx.results.lock().unwrap();
        let names: Vec<&str> = results[1..].iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, [want]);
    }
}

#[tokio::test]
async fn inv005_a_number_is_searched_as_written_and_without_spaces() {
    let server = serve(|_| Reply::status(404)).await;
    for (query, want) in [("fr:552 100 554", "552 100 554,552100554"), ("de:HRB1234", "HRB1234")] {
        run(&context(&server, &[]), json!({"query": query})).await.unwrap();
        assert_eq!(server.requests().last().unwrap().query_pairs()[0].1, want);
    }
}

#[tokio::test]
async fn inv005_a_cancelled_run_stops_before_the_next_request() {
    let server = serve(registers).await;
    let ctx = context(&server, &BOTH_KEYS);
    ctx.cancelled.set();
    let err = run(&ctx, json!({"query": "Harbour Trading"})).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
    assert!(server.requests().is_empty());
}

#[test]
fn inv005_the_manifest_needs_no_key_and_pivots_by_identifier_and_name() {
    let registry = Registry::new(vec![std::sync::Arc::new(adapter())], &[]).unwrap();
    let registered = registry.iter().next().unwrap();
    assert!(registered.missing_requirements.is_empty());
    let meta = registered.adapter.meta();
    assert_eq!(meta.pivot.get("CompanyId").map(String::as_str), Some("query"));
    assert!(!adapter().noisy(&input(json!({"query": "Harbour"}))));
    let schema = CompanyInput::json_schema();
    let fields: BTreeSet<&String> = schema["properties"].as_object().unwrap().keys().collect();
    let dumped = input(json!({"query": "Harbour"})).dump().unwrap();
    assert_eq!(dumped.as_object().unwrap().keys().collect::<BTreeSet<_>>(), fields);
    assert_eq!(
        Source::ALL.map(|s| json!(s)),
        [json!("companies_house"), json!("gleif"), json!("opencorporates")]
    );
}

// ---------- live ----------

fn live(settings: &[(&str, &str)]) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    for (field, setting) in settings {
        config.insert((*field).to_owned(), json!(std::env::var(setting).unwrap()));
    }
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder().build().unwrap();
    ctx.with_config(config).with_http(client.clone(), client)
}

#[tokio::test]
#[ignore = "live: api.gleif.org"]
async fn canary_gleif() {
    let ctx = live(&[]);
    // The name is one of hundreds with these letters, and written `BP P.L.C.`.
    run(&ctx, json!({"query": "BP plc", "jurisdiction": "gb", "max_subsidiaries": 0})).await.unwrap();
    entity(&ctx, "Company", "leiCode", "213800LH1BZH3DI6G760");
    // A direct and an ultimate parent.
    let ctx = live(&[]);
    run(&ctx, json!({"query": "549300CRVT18MXX0AG93", "max_subsidiaries": 0})).await.unwrap();
    let parent = entity(&ctx, "Company", "leiCode", "213800LH1BZH3DI6G760");
    assert_eq!(values(&entity(&ctx, "Ownership", "ownershipType", "direct"), "owner"), [parent.id.as_str()]);
    let ctx = live(&[]);
    // BP p.l.c.
    run(&ctx, json!({"query": "gb:00102498", "max_subsidiaries": 5})).await.unwrap();
    assert_eq!(
        values(&entity(&ctx, "Company", "leiCode", "213800LH1BZH3DI6G760"), "registrationNumber"),
        ["00102498"]
    );
    assert!(!entities(&ctx, "Ownership").is_empty());
}

#[tokio::test]
#[ignore = "live: api.company-information.service.gov.uk; needs HEIMDALL_ADAPTER__INV_COMPANY__COMPANIES_HOUSE_API_KEY"]
async fn canary_companies_house() {
    let ctx = live(&[("companies_house_api_key", "HEIMDALL_ADAPTER__INV_COMPANY__COMPANIES_HOUSE_API_KEY")]);
    run(&ctx, json!({"query": "00102498", "max_subsidiaries": 0})).await.unwrap();
    assert_eq!(states(&ctx)[0], "found");
    assert!(!entities(&ctx, "Directorship").is_empty());
}

#[tokio::test]
#[ignore = "live: api.opencorporates.com; needs HEIMDALL_ADAPTER__INV_COMPANY__OPENCORPORATES_API_TOKEN"]
async fn canary_opencorporates() {
    let ctx =
        live(&[("opencorporates_api_token", "HEIMDALL_ADAPTER__INV_COMPANY__OPENCORPORATES_API_TOKEN")]);
    run(&ctx, json!({"query": "us_de:2927442"})).await.unwrap();
    assert_eq!(states(&ctx)[2], "found");
}
