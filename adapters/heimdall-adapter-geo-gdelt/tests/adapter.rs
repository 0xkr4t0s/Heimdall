//! `geo_gdelt` on the SDK's `FakeContext` (04 §8, 08 §2). The bucket is a scripted server, reached as
//! the run's proxy because the adapter refuses loopback addresses. The rows are real ones of 2026-12-20
//! (`fixtures/README.md`).
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::collections::HashMap;
use std::io::{Cursor, Write};

use heimdall_adapter_geo_gdelt::{ConflictEvent, GdeltInput, Precision, adapter, parse};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled, reqwest,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const DAY: &str = include_str!("fixtures/2026-12-20_day.tsv");
const TRANSLATED: &str = include_str!("fixtures/2026-12-20_translated.tsv");
const BUCKET: &str = "http://gdelt.example.com";
const DAY_FILE: &str = "events/20261220.export.CSV.zip";
const NIGHT_FILE: &str = "gdeltv2/20261220000000.translation.export.CSV.zip";
const EMPTY_FILE: &str = "gdeltv2/20261220001500.translation.export.CSV.zip";

fn zipped(table: &str) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    out.start_file("table.CSV", zip::write::SimpleFileOptions::default()).unwrap();
    out.write_all(table.as_bytes()).unwrap();
    out.finish().unwrap().into_inner()
}

fn bucket() -> HashMap<String, Reply> {
    [(DAY_FILE, DAY), (NIGHT_FILE, TRANSLATED), (EMPTY_FILE, "")]
        .map(|(path, table)| (format!("{BUCKET}/{path}"), Reply::ok(zipped(table))))
        .into()
}

fn context(server: &ScriptedServer) -> FakeContext {
    let mut config = Adapter::meta(&adapter()).config.clone();
    config.insert("endpoint".to_owned(), json!(BUCKET));
    FakeContext::new(&adapter()).with_config(config).with_proxy_http(&server.url())
}

fn input(extra: Value) -> GdeltInput {
    let mut raw = json!({"bbox": [22, 44, 40, 53], "date_from": "2026-12-20", "date_to": "2026-12-20"});
    for (key, value) in extra.as_object().unwrap() {
        raw[key] = value.clone();
    }
    GdeltInput::validate(&raw).unwrap()
}

async fn run(files: HashMap<String, Reply>, extra: Value) -> (FakeContext, Result<RunSummary, AdapterError>) {
    let server = ScriptedServer::routes(files).await.unwrap();
    let ctx = context(&server);
    let result = adapter().run(&ctx, input(extra)).await;
    (ctx, result)
}

fn events(ctx: &FakeContext) -> Vec<ConflictEvent> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

fn ids(events: &[ConflictEvent]) -> Vec<&str> {
    events.iter().map(|e| e.event_id.as_str()).collect()
}

#[tokio::test]
async fn geo006_lists_the_reports_in_the_area_with_the_rows_as_evidence() {
    let (ctx, result) = run(bucket(), json!({})).await;
    let summary = result.unwrap();
    let found = events(&ctx);
    // One article's three rows on Kramatorsk are one report. The meeting (04), the protest in Tel Aviv
    // and the row placed only in "Ukraine" are not among them.
    assert_eq!(ids(&found), ["1338928047", "1338891990", "1338892149"]);
    let first = &found[0];
    assert_eq!((first.rank, first.source.as_str(), first.date.as_str()), (1, "gdelt", "2026-12-20"));
    assert_eq!((first.event_type.as_str(), first.code.as_str()), ("Military force", "190"));
    assert_eq!((first.lat, first.lon, first.precision), (48.723, 37.5563, Precision::Place));
    assert_eq!(first.place, "Kramatorsk, Donets'ka Oblast', Ukraine");
    assert_eq!(first.actors, ["REGIONAL GOVERNOR", "DONETSK"]);
    assert_eq!(first.mentions, 48);
    assert_eq!(first.other_event_ids, ["1338928307", "1338928321"]);
    assert!(first.url.as_deref().unwrap().starts_with("https://www.arabnews.com/"));

    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    assert_eq!(first.evidence_sha256.as_deref(), Some(captures[0].sha256.as_str()));
    let evidence: Value = serde_json::from_slice(&ctx.blob(&captures[0].sha256).unwrap()).unwrap();
    let rows = evidence["events"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|r| DAY.lines().chain(TRANSLATED.lines()).any(|l| r == l)));
    let files = evidence["source"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0]["url"], format!("{BUCKET}/{DAY_FILE}"));
    assert_eq!(files[0]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(evidence["source"]["missing"].as_array().unwrap().len(), 94);
    assert_eq!(evidence["search"]["date_from"], "2026-12-20");

    assert_eq!(
        summary.message,
        "3 news reports at 2 places; 1 left out, placed only in a region or country; 94 files are missing at \
         the source; read by software, not checked"
    );
    assert_eq!((summary.results, summary.evidence), (3, 1));
    assert!(ctx.emits().is_empty(), "nothing goes to the graph unasked");
}

#[tokio::test]
async fn geo006_listed_reports_become_entities_when_asked() {
    let (ctx, result) = run(bucket(), json!({"add_to_graph": true, "max_results": 2})).await;
    assert!(result.unwrap().message.contains("the 2 most mentioned listed"));
    let entities = ctx.entities();
    assert_eq!(entities.len(), 2);
    let kramatorsk = entities.values().find(|e| e.props["sourceEventId"] == ["1338928047"]).unwrap();
    assert_eq!(kramatorsk.schema, "HdConflictEvent");
    let prop = |name: &str| kramatorsk.props[name].join("|");
    assert_eq!(prop("source"), "gdelt");
    assert_eq!(prop("eventType"), "Military force");
    assert_eq!(prop("startDate"), "2026-12-20");
    assert_eq!(prop("location"), "Kramatorsk, Donets'ka Oblast', Ukraine");
    assert!(prop("summary").contains("not checked"));
    assert!(prop("sourceUrl").starts_with("https://www.arabnews.com/"));
    let emits = ctx.emits();
    let cited = emits[0].options.evidence.as_ref().unwrap();
    assert_eq!(cited.sha256.to_string(), ctx.captures()[0].sha256);
}

#[tokio::test]
async fn geo006_the_options_pick_other_events() {
    let list = async |extra| {
        let (ctx, result) = run(bucket(), extra).await;
        result.unwrap();
        events(&ctx)
    };
    let vague = list(json!({"exact_places": false})).await;
    assert_eq!(vague.len(), 4);
    let ukraine = vague.iter().find(|e| e.place == "Ukraine").unwrap();
    assert_eq!(ukraine.precision, Precision::Country);
    let protests = list(json!({"events": "protest", "bbox": [34, 29, 36, 34]})).await;
    assert_eq!((ids(&protests), protests[0].event_type.as_str()), (vec!["1338890565"], "Demonstration"));
    assert_eq!(list(json!({"min_mentions": 10})).await.len(), 2);
    assert_eq!(ids(&list(json!({"translated": false})).await), ["1338928047"]);
    // Two triangles whose boxes hold both places.
    let donetsk = json!([[33, 53], [39, 44], [39, 53], [33, 53]]);
    let crimea = json!([[32, 44], [38, 44], [32, 49.5], [32, 44]]);
    let polygon = |ring| json!({"bbox": null, "polygon": {"type": "Polygon", "coordinates": [ring]}});
    assert_eq!(ids(&list(polygon(crimea)).await), ["1338891990", "1338892149"]);
    assert_eq!(ids(&list(polygon(donetsk)).await), ["1338928047"]);
}

#[tokio::test]
async fn geo006_a_day_without_its_file_is_read_by_the_quarter_hour() {
    let mut files = bucket();
    files.remove(&format!("{BUCKET}/{DAY_FILE}"));
    files.insert(
        format!("{BUCKET}/gdeltv2/20261220120000.export.CSV.zip"),
        Reply::ok(zipped(&TRANSLATED.replace("1338891990", "77").replace("1338892149", "78"))),
    );
    let (ctx, result) = run(files, json!({"translated": false})).await;
    result.unwrap();
    assert_eq!(ids(&events(&ctx)), ["77", "78"]);
}

#[tokio::test]
async fn geo006_a_gap_at_the_source_is_said_and_is_not_an_empty_answer() {
    let (ctx, result) =
        run(HashMap::new(), json!({"date_from": "2025-06-15", "date_to": "2025-06-15"})).await;
    let summary = result.unwrap();
    assert_eq!(summary.message, "GDELT has no files for 2025-06-15");
    assert_eq!((summary.results, summary.evidence, ctx.captures().len()), (0, 0, 0));

    let (_, result) = run(bucket(), json!({"date_from": "2026-12-18"})).await;
    let message = result.unwrap().message;
    assert!(message.contains("GDELT has no files for 2 days from 2026-12-18 to 2026-12-19"), "{message}");

    let (_, result) = run(bucket(), json!({"date_from": "2999-01-01", "date_to": "2999-01-02"})).await;
    assert_eq!(result.unwrap_err().class, ErrorClass::InvalidInput);
}

#[tokio::test]
async fn geo006_a_passing_failure_is_asked_again_and_a_lasting_one_ends_the_run() {
    let server = ScriptedServer::start({
        let files = bucket();
        let failed = std::sync::atomic::AtomicBool::new(false);
        move |request| {
            if request.target.ends_with(DAY_FILE) && !failed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return Reply::status(503);
            }
            files.get(&request.target).cloned().unwrap_or_else(|| Reply::status(404))
        }
    })
    .await
    .unwrap();
    let ctx = context(&server);
    adapter().run(&ctx, input(json!({"translated": false}))).await.unwrap();
    assert_eq!(events(&ctx).len(), 1);

    let mut files = bucket();
    files.insert(format!("{BUCKET}/{DAY_FILE}"), Reply::ok("not a zip"));
    let (ctx, result) = run(files, json!({})).await;
    let error = result.unwrap_err();
    assert_eq!(error.class, ErrorClass::ParseError);
    assert!(error.message.contains(DAY_FILE), "{}", error.message);
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn geo006_a_cancelled_run_stops() {
    let server = ScriptedServer::routes(bucket()).await.unwrap();
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(is_cancelled(&adapter().run(&ctx, input(json!({}))).await.unwrap_err()));
}

#[test]
fn geo006_rows_that_do_not_fit_are_left_out_and_a_new_format_is_an_error() {
    let read = |table: &str| parse::matches(table, &input(json!({})));
    let row = DAY.lines().next().unwrap();
    let dated = |day: &str| row.replacen("\t20261220\t", &format!("\t{day}\t"), 1);
    assert_eq!(read(row).unwrap().rows.len(), 1);
    // News of this day about another one, an impossible day, a place without coordinates.
    for other in [dated("20251220"), dated("20261299"), row.replace("\t48.723\t37.5563\t", "\t\t\t")] {
        assert!(read(&other).unwrap().rows.is_empty());
    }
    assert_eq!(read(&format!("half a row\n{row}\n")).unwrap().rows.len(), 1);
    assert_eq!(read("a\tb\tc\n").unwrap_err().class, ErrorClass::ParseError);
    assert_eq!(read("").unwrap(), parse::Matches::default());
}

#[test]
fn geo006_a_code_reads_in_words() {
    let words = ["190", "195", "1831", "145", "140", "200", "173", "154", "99"].map(parse::event_type);
    assert_eq!(
        words,
        [
            "Military force",
            "Air strike",
            "Bombing",
            "Riot",
            "Protest",
            "Mass violence",
            "Arrest or charge",
            "Armed forces mobilised",
            "Event",
        ]
    );
}

/// A past day of real files, in one of the places with the most news of fighting.
#[tokio::test]
#[ignore = "live: storage.googleapis.com"]
async fn canary_a_day_of_events_in_ukraine() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = reqwest::Client::builder().build().unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(client.clone(), client);
    let summary = adapter().run(&ctx, input(json!({}))).await.unwrap();
    println!("{}", summary.message);
    let found = events(&ctx);
    for e in found.iter().take(15) {
        println!("{:>4} {} {} | {} | {:?}", e.mentions, e.date, e.event_type, e.place, e.url);
    }
    assert!(found.len() > 50, "{} reports", found.len());
    assert!(found.iter().any(|e| e.place.contains("Ukraine")));
}
