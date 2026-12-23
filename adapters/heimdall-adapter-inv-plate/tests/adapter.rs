//! `inv_plate` (INV-012): inputs, each service's answers, and runs against scripted services.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_inv_plate::{PlateInput, UNREADABLE_KEYS, adapter, services};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary};
use heimdall_core::plates::{SERVICES, services_for};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const KEY: &str = "test-key-not-real";

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Every service behind one proxy, each at its own host over plain HTTP.
fn all(req: &SeenRequest) -> Reply {
    let name = match req.target.split("//").nth(1).and_then(|t| t.split('/').next()).unwrap() {
        "opendata.rdw.nl" if req.target.contains("m9d7-ebf2") => "rdw_vehicle.json",
        "opendata.rdw.nl" => "rdw_fuel.json",
        "data.gov.il" => "gov_il.json",
        "opencar.data.gov.gr" => "opencar_gr.json",
        "driver-vehicle-licensing.api.gov.uk" => "dvla.json",
        "akfell-datautlevering.atlas.vegvesen.no" => "vegvesen.json",
        "api.motorapi.dk" => "motorapi.json",
        "baza-gai.com.ua" => "baza_gai.json",
        "www.carjam.co.nz" => "carjam.json",
        "api.carsxe.com" => "carsxe.json",
        "www.regcheck.org.uk" => "regcheck.xml",
        other => panic!("asked {other}"),
    };
    Reply::ok(fixture(name))
}

/// `keys`: the services whose key is set.
fn context(server: &ScriptedServer, keys: &[&str]) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut config = ctx.config.clone();
    for service in &SERVICES {
        let field = format!("{}_endpoint", service.id);
        let plain = config[&field].as_str().unwrap().replace("https://", "http://");
        config.insert(field, json!(plain));
        if let Some(key) = service.key.filter(|_| keys.contains(&service.id)) {
            config.insert(key.to_owned(), json!(KEY));
        }
    }
    config.insert("carjam_wait_s".to_owned(), json!(0));
    ctx.with_config(config).with_proxy_http(&server.url())
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, PlateInput::validate(&raw).unwrap()).await
}

/// `(service, status)` of the run's first result.
fn states(ctx: &FakeContext) -> Vec<(String, String)> {
    let lookup = &ctx.results()[0];
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    lookup["services"].as_array().unwrap().iter().map(|s| (text(&s["service"]), text(&s["status"]))).collect()
}

fn pair(service: &str, status: &str) -> (String, String) {
    (service.to_owned(), status.to_owned())
}

// ---------- input ----------

#[test]
fn inv012_the_input_is_a_plate_and_its_country() {
    let read = |raw: Value| PlateInput::validate(&raw).map(|i| i.record());
    assert_eq!(read(json!({"plate": "ab12 cde", "country": "United Kingdom"})).unwrap(), "gb:AB12CDE");
    assert_eq!(read(json!({"plate": "ab12 cde", "country": "uk"})).unwrap(), "gb:AB12CDE");
    assert_eq!(read(json!({"plate": "gb:AB12 CDE"})).unwrap(), "gb:AB12CDE"); // the pivot's value
    assert_eq!(read(json!({"plate": "7abc123", "country": "US", "state": "ca"})).unwrap(), "us-ca:7ABC123");
    assert_eq!(read(json!({"plate": "us-ca:7ABC123"})).unwrap(), "us-ca:7ABC123");
    // A state is left out where plates are the country's.
    assert_eq!(read(json!({"plate": "XX-999-X", "country": "NL", "state": "ZH"})).unwrap(), "nl:XX999X");
    let input = PlateInput::validate(&json!({"plate": "us-ca:7ABC123"})).unwrap();
    assert_eq!(PlateInput::validate(&input.dump().unwrap()).unwrap(), input); // a stored input runs again

    let fails = |raw: Value| {
        let errors = PlateInput::validate(&raw).unwrap_err();
        errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    };
    assert!(fails(json!({"plate": "AB12CDE"})).contains("country"));
    assert!(fails(json!({"plate": "AB1? CDE", "country": "GB"})).contains("Every character"));
    assert!(fails(json!({"plate": "7ABC123", "country": "US"})).contains("name the state"));
    assert!(
        fails(json!({"plate": "7ABC123", "country": "US", "state": "California"})).contains("short form")
    );
    assert!(fails(json!({"plate": "123", "country": "KP"})).contains("No service"));
    for bad in [json!([]), json!({}), json!({"plate": 5}), json!({"plate": "--", "country": "GB"})] {
        assert!(PlateInput::validate(&bad).is_err(), "{bad}");
    }
}

#[test]
fn days_are_read_in_the_services_spellings() {
    for (text, day) in [
        ("20200709", Some("2020-07-09")),
        ("2020-07-09T00:00:00.000", Some("2020-07-09")),
        ("03.04.2021", Some("2021-04-03")),
        ("2021-3", Some("2021-03")),
        ("07/06/2018", None), // June or July
        ("soon", None),
        ("", None),
    ] {
        assert_eq!(services::day(text).as_deref(), day, "{text}");
    }
}

// ---------- each service ----------

#[tokio::test]
async fn inv012_every_service_gives_the_vehicle_and_never_its_keeper() {
    let cases = [
        ("rdw", json!({"plate": "XX-999-X", "country": "NL"}), "TESTMERK EEN", "2018-07-04"),
        ("gov_il", json!({"plate": "12-345-67", "country": "IL"}), "יצרן בדיקה TEST ONE", "2021-03"),
        (
            "opencar_gr",
            json!({"plate": "XXX-1234", "country": "GR"}),
            "DEMO MOTORS SAMPLE SAMPLE",
            "2015-06-15",
        ),
        ("dvla", json!({"plate": "AA19 AAA", "country": "GB"}), "TESTMAKE", "2019-03"),
        ("vegvesen", json!({"plate": "ZZ 00000", "country": "NO"}), "TESTMERKE TEST TO", "2020-05-06"),
        ("motorapi", json!({"plate": "ZZ 00 000", "country": "DK"}), "Testmake Three", "2019-08-26"),
        ("baza_gai", json!({"plate": "АА 0000 ХХ", "country": "UA"}), "TESTMAKE FOUR", ""),
        ("carjam", json!({"plate": "ZZZ000", "country": "NZ"}), "TESTMAKE FIVE", "2017-08-28"),
        ("carsxe", json!({"plate": "0TEST00", "country": "US", "state": "CA"}), "Testmake Six", ""),
        ("regcheck", json!({"plate": "ZZ-000-ZZ", "country": "FR"}), "TESTMAKE SEVEN & CO", ""),
    ];
    assert_eq!(cases.len(), SERVICES.len());
    for (service, input, model, first) in cases {
        let server = ScriptedServer::start(all).await.unwrap();
        let ctx = context(&server, &[service]);
        let summary = run(&ctx, input).await.unwrap_or_else(|e| panic!("{service}: {}", e.message));
        assert!(states(&ctx).contains(&pair(service, "found")), "{service}: {:?}", states(&ctx));
        assert_eq!((summary.results, ctx.results().len()), (1, 2), "{service}");
        let vehicle = &ctx.results()[1];
        assert_eq!(vehicle["first_registered"].as_str().unwrap_or_default(), first, "{service}: {vehicle}");
        let cited = vehicle["evidence_sha256"].as_str().unwrap().to_owned();
        assert!(ctx.captures().iter().any(|c| c.sha256 == cited), "{service}");

        let emits = ctx.emits();
        assert_eq!((emits.len(), emits[0].schema.as_str()), (1, "Vehicle"), "{service}");
        assert_eq!(emits[0].props.get("model"), [model], "{service}");
        assert!(emits[0].props.get("owner").is_empty() && emits[0].props.get("operator").is_empty());

        // NFR-008, and nothing about people: not in results, evidence, graph or log.
        let blobs: Vec<String> = ctx
            .captures()
            .iter()
            .map(|c| String::from_utf8_lossy(&ctx.blob(&c.sha256).unwrap()).into_owned())
            .collect();
        let kept =
            format!("{:?}{:?}{:?}{:?}{blobs:?}", ctx.results(), ctx.log_lines(), ctx.captures(), emits);
        for never in [KEY, "Jane Example", "Example Street", "EXAMPLETOWN", "I know this driver", "Приклад"]
        {
            assert!(!kept.contains(never), "{service} kept {never}");
        }
    }
}

#[tokio::test]
async fn inv012_requests_are_written_as_each_service_documents() {
    let ask = async |service: &'static str, input: Value| {
        let server = ScriptedServer::start(all).await.unwrap();
        run(&context(&server, &[service]), input).await.unwrap();
        server.requests()
    };
    let seen = ask("dvla", json!({"plate": "AA19 AAA", "country": "GB"})).await;
    assert_eq!((seen[0].method.as_str(), seen[0].header("x-api-key")), ("POST", Some(KEY)));
    assert_eq!(
        serde_json::from_slice::<Value>(&seen[0].body).unwrap(),
        json!({"registrationNumber": "AA19AAA"})
    );

    let seen = ask("vegvesen", json!({"plate": "ZZ 00000", "country": "NO"})).await;
    assert!(
        seen[0].target.ends_with("/enkeltoppslag/kjoretoydata?kjennemerke=ZZ00000"),
        "{}",
        seen[0].target
    );
    assert_eq!(seen[0].header("svv-authorization"), Some(format!("Apikey {KEY}").as_str()));

    let seen = ask("motorapi", json!({"plate": "ZZ00000", "country": "DK"})).await;
    assert!(seen[0].target.ends_with("/v2/vehicles/ZZ00000?identifier_type=registration_number"));
    assert_eq!(seen[0].header("authorization"), Some(format!("Bearer {KEY}").as_str()));

    let seen = ask("baza_gai", json!({"plate": "АА 0000 ХХ", "country": "UA"})).await;
    assert!(seen[0].target.ends_with("/nomer/AA0000XX"), "{}", seen[0].target); // Latin letters
    assert_eq!(seen[0].header("x-api-key"), Some(KEY));

    let seen = ask("carsxe", json!({"plate": "0TEST00", "country": "US", "state": "CA"})).await;
    let query = format!("?key={KEY}&plate=0TEST00&country=US&state=CA");
    assert!(seen[0].target.ends_with(&query), "{}", seen[0].target);

    // The key goes in the body, so in no address.
    let seen = ask("regcheck", json!({"plate": "BEW76P", "country": "AU", "state": "NSW"})).await;
    assert!(seen[0].target.ends_with("/api/reg.asmx/CheckAustralia"), "{}", seen[0].target);
    let body = String::from_utf8(seen[0].body.clone()).unwrap();
    assert_eq!(body, format!("RegistrationNumber=BEW76P&username={KEY}&State=NSW"));

    let seen = ask("gov_il", json!({"plate": "12-345-67", "country": "IL"})).await;
    assert!(
        seen[0].query_pairs().contains(&("filters".to_owned(), r#"{"mispar_rechev":1234567}"#.to_owned()))
    );
}

#[test]
fn every_country_of_regcheck_has_an_operation() {
    let regcheck = SERVICES.iter().find(|s| s.id == "regcheck").unwrap();
    for country in regcheck.countries {
        assert!(services::regcheck_operation(country).is_some(), "{country}");
    }
}

// ---------- which services are asked ----------

#[tokio::test]
async fn inv012_paid_services_are_asked_only_when_nothing_was_found() {
    let server = ScriptedServer::start(all).await.unwrap();
    let ctx = context(&server, &["dvla", "carsxe"]);
    run(&ctx, json!({"plate": "AA19AAA", "country": "GB"})).await.unwrap();
    assert_eq!(
        states(&ctx),
        [pair("dvla", "found"), pair("carsxe", "not_asked"), pair("regcheck", "not_asked")]
    );
    assert_eq!((server.requests().len(), ctx.tokens()), (1, 1));

    let ctx = context(&server, &["dvla", "carsxe"]);
    run(&ctx, json!({"plate": "AA19AAA", "country": "GB", "all_services": true})).await.unwrap();
    assert_eq!(states(&ctx)[1], pair("carsxe", "found"));
    let ids: Vec<String> = ctx.emits().iter().map(|e| e.id.clone()).collect();
    assert_eq!((ids.len(), &ids[0]), (2, &ids[1])); // one plate, one entity
}

#[tokio::test]
async fn inv012_a_country_without_a_key_says_which_to_enter() {
    let server = ScriptedServer::start(all).await.unwrap();
    let ctx = context(&server, &[]);
    let err = run(&ctx, json!({"plate": "ZZ000ZZ", "country": "FR"})).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert_eq!(err.message, "Plates of FR need a key: enter one in Settings for RegCheck");
    // The result tells the screen which key it is.
    assert_eq!(ctx.results()[0]["services"][0]["needs_key"], json!(true));
    assert!(server.requests().is_empty());

    let mut config = context(&server, &["regcheck"]).config.clone();
    config.insert(UNREADABLE_KEYS.to_owned(), json!(["regcheck"]));
    let ctx = context(&server, &[]).with_config(config);
    let err = run(&ctx, json!({"plate": "ZZ000ZZ", "country": "FR"})).await.unwrap_err();
    assert!(err.message.contains("can't be decrypted"), "{}", err.message);
    assert!(server.requests().is_empty());
}

// ---------- failures ----------

/// One service answering `reply`, and what a run makes of it.
async fn refused(
    service: &'static str,
    input: Value,
    reply: Reply,
) -> (Result<RunSummary, AdapterError>, FakeContext) {
    let server = ScriptedServer::start(move |_| reply.clone()).await.unwrap();
    let ctx = context(&server, &[service]);
    let outcome = run(&ctx, input).await;
    (outcome, ctx)
}

#[tokio::test]
async fn inv012_no_such_plate_is_an_answer_and_a_refusal_an_error() {
    let gb = json!({"plate": "AA19AAA", "country": "GB"});
    let us = json!({"plate": "0TEST00", "country": "US", "state": "CA"});
    let fr = json!({"plate": "ZZ000ZZ", "country": "FR"});
    let nz = json!({"plate": "ZZZ000", "country": "NZ"});
    let empty = r#"{"success": true, "result": {"records": []}}"#;
    for (service, input, reply) in [
        ("dvla", &gb, Reply::status(404)),
        ("carsxe", &us, Reply::status(404).body(r#"{"success": false, "message": "No data found"}"#)),
        ("regcheck", &fr, Reply::ok("<Vehicle><vehicleJson></vehicleJson></Vehicle>")),
        ("regcheck", &fr, Reply::status(500).body("No data available")),
        ("carjam", &nz, Reply::ok(r#"{"code": -1, "message": "Vehicle not found"}"#)),
        ("rdw", &json!({"plate": "XX999X", "country": "NL"}), Reply::ok("[]")),
        ("gov_il", &json!({"plate": "1234567", "country": "IL"}), Reply::ok(empty)),
        (
            "vegvesen",
            &json!({"plate": "ZZ00000", "country": "NO"}),
            Reply::ok(r#"{"kjoretoydataListe": []}"#),
        ),
    ] {
        let (outcome, ctx) = refused(service, input.clone(), reply).await;
        let summary = outcome.unwrap_or_else(|e| panic!("{service}: {}", e.message));
        assert!(summary.message.starts_with("No vehicle found for"), "{}", summary.message);
        assert!(states(&ctx).contains(&pair(service, "nothing")), "{service}");
        assert!(ctx.emits().is_empty() && ctx.captures().is_empty(), "{service}");
    }

    let echo = format!(r#"{{"success": false, "message": "The key {KEY} is disabled"}}"#);
    for (service, input, reply, class) in [
        ("dvla", &gb, Reply::status(403), ErrorClass::NotConfigured),
        ("dvla", &gb, Reply::status(429), ErrorClass::RateLimited),
        ("dvla", &gb, Reply::status(503), ErrorClass::SourceUnavailable),
        ("dvla", &gb, Reply::ok("<html>"), ErrorClass::ParseError),
        ("carsxe", &us, Reply::status(401).body(echo), ErrorClass::NotConfigured),
        ("regcheck", &fr, Reply::status(500).body("Your username is incorrect"), ErrorClass::NotConfigured),
        ("regcheck", &fr, Reply::status(500).body("Try again"), ErrorClass::SourceUnavailable),
        (
            "carjam",
            &nz,
            Reply::ok(r#"{"code": -1, "message": "Invalid API key"}"#),
            ErrorClass::NotConfigured,
        ),
        ("carjam", &nz, Reply::ok("null"), ErrorClass::SourceUnavailable), // still fetching
    ] {
        let (outcome, ctx) = refused(service, input.clone(), reply).await;
        let err = outcome.unwrap_err();
        assert_eq!(err.class, class, "{service}: {}", err.message);
        assert!(!err.message.contains(KEY), "{}", err.message);
        // What will be tried again gives nothing out, so it repeats nothing.
        assert_eq!(ctx.results().is_empty(), err.retryable(), "{service}: {}", err.message);
    }
}

#[tokio::test]
async fn inv012_a_failed_service_does_not_lose_anothers_answer() {
    let server = ScriptedServer::start(|req: &SeenRequest| {
        if req.target.contains("driver-vehicle") { Reply::status(503) } else { all(req) }
    })
    .await
    .unwrap();
    let ctx = context(&server, &["dvla", "carsxe"]);
    let summary = run(&ctx, json!({"plate": "AA19AAA", "country": "GB"})).await.unwrap();
    assert_eq!(states(&ctx)[..2], [pair("dvla", "failed"), pair("carsxe", "found")]);
    assert!(summary.message.contains("HTTP 503"), "{}", summary.message);
}

#[tokio::test]
async fn a_cancelled_run_sends_nothing() {
    let server = ScriptedServer::start(all).await.unwrap();
    let ctx = context(&server, &["dvla"]);
    ctx.cancelled.set();
    let err = run(&ctx, json!({"plate": "AA19AAA", "country": "GB"})).await.unwrap_err();
    assert!(heimdall_adapter_sdk::is_cancelled(&err));
    assert!(server.requests().is_empty());
}

// ---------- manifest ----------

#[test]
fn the_manifest_has_an_endpoint_for_each_service_and_the_docs_its_rate() {
    let meta = adapter().meta().clone();
    assert!(meta.requires.is_empty()); // three countries need no key
    assert_eq!(meta.pivot.get("NumberPlate").map(String::as_str), Some("plate"));
    for service in &SERVICES {
        assert!(meta.config.contains_key(&format!("{}_endpoint", service.id)), "{}", service.id);
    }
    for country in ["NL", "IL", "GR"] {
        assert!(services_for(country).next().unwrap().key.is_none(), "{country}");
    }
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let row = doc.lines().find(|l| l.contains("`inv_plate`")).unwrap();
    assert!(row.contains("1 request / s"), "{row}");
    assert_eq!((meta.rate_limit.rate, meta.rate_limit.per_seconds, meta.rate_limit.burst), (1.0, 1.0, 1));
}

// ---------- canary ----------

/// The Greek register's own sample plate, which stands for no vehicle.
#[tokio::test]
#[ignore = "live: opencar.data.gov.gr"]
async fn canary_the_greek_sample_plate_answers_as_documented() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = heimdall_adapter_sdk::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(client.clone(), client);
    let found = run(&ctx, json!({"plate": "XXX1234", "country": "GR"})).await.unwrap();
    assert_eq!(found.results, 1, "{}", found.message);
    assert!(ctx.results()[1]["make"].is_string() && ctx.results()[1]["first_registered"].is_string());
}
