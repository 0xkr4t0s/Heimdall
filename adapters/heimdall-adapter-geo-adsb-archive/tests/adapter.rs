//! `geo_adsb_archive` on the SDK's `FakeContext` (04 §8, 08 §2). A scripted server plays GitHub: the
//! lists, the releases with their redirects, and range requests into a tar file laid out as adsb.lol's
//! are. The snapshots are cut from the real one of 2026-12-20 23:30 UTC (`fixtures/README.md`).
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::{Compression, write::GzEncoder};
use heimdall_adapter_geo_adsb_archive::input::{AdsbArchiveInput, Place};
use heimdall_adapter_geo_adsb_archive::{adapter, snapshot};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled, reqwest,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::macros::datetime;

const REAL: &[u8] = include_bytes!("fixtures/2026-12-20_2330.bin.ttf");
const REAL_START: OffsetDateTime = datetime!(2026-12-20 23:30 UTC);
const LISTS: &str = "http://lists.example.com/adsblol";
const FILES: &str = "http://files.example.com/adsblol";
const STORE: &str = "http://store.example.com";
const HALF_HOUR_MS: i64 = 1_800_000;

fn ms(at: OffsetDateTime) -> i64 {
    at.unix_timestamp() * 1000
}

/// The real snapshot, as if it were that of another half hour.
fn moved(to: OffsetDateTime) -> Vec<u8> {
    let mut raw = snapshot::unpack(REAL).unwrap();
    for r in raw.chunks_exact_mut(16).filter(|r| r[..4] == 0x0e7f_7c9d_u32.to_le_bytes()) {
        let part = |at: usize| u64::from(u32::from_le_bytes(r[at..at + 4].try_into().unwrap()));
        let time = (part(4) << 32 | part(8)).cast_signed() + ms(to) - ms(REAL_START);
        r[4..8].copy_from_slice(&u32::try_from(time >> 32).unwrap().to_le_bytes());
        r[8..12].copy_from_slice(&u32::try_from(time & 0xffff_ffff).unwrap().to_le_bytes());
    }
    gzip(&raw)
}

fn gzip(raw: &[u8]) -> Vec<u8> {
    let mut out = GzEncoder::new(Vec::new(), Compression::fast());
    out.write_all(raw).unwrap();
    out.finish().unwrap()
}

/// A tar member as GNU tar writes it.
fn member(tar: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut head = [0_u8; 512];
    head[..name.len()].copy_from_slice(name.as_bytes());
    head[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    head[156] = if data.is_empty() { b'5' } else { b'0' };
    head[257..265].copy_from_slice(b"ustar  \0");
    head[148..156].fill(b' ');
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    tar.extend(head);
    tar.extend(data);
    tar.resize(tar.len().next_multiple_of(512), 0);
}

/// Where the snapshots lie among the traces.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Order {
    First,
    Middle,
    Last,
}

/// A day's tar with its 48 snapshots in no order: `real` ones, and otherwise filler of up to 1.7 MB.
fn tar(order: Order, real: &HashMap<u8, Vec<u8>>, left_out: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    member(&mut out, ".", b"");
    member(&mut out, "./README.txt", b"about");
    let traces = |out: &mut Vec<u8>, n: usize| {
        for i in 0..n {
            member(
                out,
                &format!("./traces/{:02x}/trace_full_{i:06x}.json", i % 256),
                &vec![7; 90_000 + i * 97],
            );
        }
    };
    if order != Order::First {
        member(&mut out, "./traces", b"");
        traces(&mut out, if order == Order::Middle { 300 } else { 700 });
    }
    member(&mut out, "./heatmap", b"");
    for n in 0..48_u8 {
        let number = u8::try_from(u32::from(n) * 29 % 48).unwrap();
        if !left_out.contains(&number) {
            let filler = || vec![9; 100_000 + usize::from(n) * 33_000];
            let data = real.get(&number).cloned().unwrap_or_else(filler);
            member(&mut out, &format!("./heatmap/{number:02}.bin.ttf"), &data);
        }
    }
    member(&mut out, "./acas", b"");
    member(&mut out, "./acas/acas.csv.gz", &[1; 5000]);
    if order != Order::Last {
        if order == Order::First {
            member(&mut out, "./traces", b"");
        }
        traces(&mut out, 300);
    }
    member(&mut out, "./LICENSE-ODbL.txt", b"licence");
    out.resize(out.len() + 10_240, 0);
    out
}

/// GitHub with these lists (by year) and releases (by name, cut into parts of `cut` bytes, or one file).
struct GitHub {
    lists: HashMap<i32, String>,
    releases: HashMap<String, Vec<u8>>,
    cut: Option<usize>,
}

fn list(lines: &[(&str, &[(&str, u32)])]) -> String {
    let mut out = "# Releases\n".to_owned();
    for (day, releases) in lines {
        out += &format!("- {day} ");
        for (name, size) in *releases {
            out += &format!("[planes-readsb-{name} ({size} MiB)](https://github.com/x) ");
        }
        out += "\n";
    }
    out
}

impl GitHub {
    /// One day with one release.
    fn one(tar: Vec<u8>) -> Self {
        Self {
            lists: [(2026, list(&[("2026-12-20", &[("prod-0", 3377)])]))].into(),
            releases: [("v2026.12.20-planes-readsb-prod-0".to_owned(), tar)].into(),
            cut: None,
        }
    }

    fn answer(&self, request: &SeenRequest) -> Reply {
        let target = request.target.as_str();
        if let Some(rest) = target.strip_prefix(LISTS) {
            let year = rest.strip_prefix("/globe_history_").and_then(|r| r[..4].parse().ok()).unwrap();
            assert!(rest.ends_with("/main/RELEASES.md"));
            return self.lists.get(&year).map_or_else(|| Reply::status(404), |l| Reply::ok(l.as_str()));
        }
        let file = target.rsplit('/').next().unwrap().split('?').next().unwrap();
        let (name, part) = file.split_once(".tar").unwrap();
        let Some(tar) = self.releases.get(name) else { return Reply::status(404) };
        let data: &[u8] = match (self.cut, part) {
            (None, "") => tar,
            (Some(cut), part) if part.starts_with(".a") => {
                let n = usize::from(part.as_bytes()[2] - b'a');
                match tar.chunks(cut).nth(n) {
                    Some(chunk) => chunk,
                    None => return Reply::status(404),
                }
            }
            _ => return Reply::status(404),
        };
        if target.starts_with(FILES) {
            return Reply::status(302).header("location", &format!("{STORE}/{file}?sig=1"));
        }
        let range = request.header("range").unwrap().strip_prefix("bytes=").unwrap();
        let (from, to) = range.split_once('-').unwrap();
        let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
        Reply::status(206)
            .header("content-range", &format!("bytes {from}-{to}/{}", data.len()))
            .body(&data[from..=to])
    }

    async fn start(self) -> ScriptedServer {
        ScriptedServer::start(move |request| self.answer(request)).await.unwrap()
    }
}

fn context(server: &ScriptedServer) -> FakeContext {
    let mut config = Adapter::meta(&adapter()).config.clone();
    config.insert("lists".to_owned(), json!(LISTS));
    config.insert("files".to_owned(), json!(FILES));
    FakeContext::new(&adapter()).with_config(config).with_proxy_http(&server.url())
}

/// Heathrow, 23:30 to midnight, unless `extra` says otherwise.
fn input(extra: Value) -> AdsbArchiveInput {
    let mut raw =
        json!({"lat": 51.47, "lon": -0.4543, "from": "2026-12-20T23:30:00Z", "to": "2026-12-21T00:00:00Z"});
    for (key, value) in extra.as_object().unwrap() {
        raw[key] = value.clone();
    }
    AdsbArchiveInput::validate(&raw).unwrap()
}

async fn run(github: GitHub, extra: Value) -> (FakeContext, Result<RunSummary, AdapterError>) {
    let server = github.start().await;
    let ctx = context(&server);
    let result = adapter().run(&ctx, input(extra)).await;
    (ctx, result)
}

fn real() -> HashMap<u8, Vec<u8>> {
    [(47, REAL.to_vec())].into()
}

fn seen(ctx: &FakeContext) -> Vec<String> {
    ctx.results().iter().map(|r| r["icao24"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn geo030_lists_the_aircraft_around_a_point_with_every_position_as_evidence() {
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), json!({})).await;
    let summary = result.unwrap();
    assert_eq!(
        summary.message,
        "2 aircraft; 1 MB read; only aircraft that send their position and were heard by a receiver are in it"
    );
    assert_eq!((summary.results, summary.evidence), (2, 1));
    // Expected values from a separate decoder in Python.
    let results = ctx.results();
    let baw = &results[0];
    assert_eq!(seen(&ctx), ["405bfb", "4d2234"]);
    assert_eq!((&baw["callsigns"], &baw["squawks"]), (&json!(["BAW59"]), &json!(["2261"])));
    assert_eq!(
        (&baw["rank"], &baw["source"], &baw["within_s"]),
        (&json!(1), &json!("adsb.lol"), &json!(10.0))
    );
    assert_eq!(
        baw["nearest"],
        json!({
            "distance_m": 377.0, "ts": "2026-12-20T23:34:20Z", "lat": 51.466_621, "lon": -0.454_726,
            "alt_baro_ft": null, "gs_kt": 18.5, "on_ground": true, "by": "adsb",
        })
    );
    assert_eq!(baw["positions"], 81);
    let points = baw["points"].as_array().unwrap();
    assert_eq!(points.len(), 81);
    assert_eq!(
        points[80],
        json!({
            "ts": "2026-12-20T23:48:30Z", "lat": 51.312_809, "lon": -0.562_21, "alt_baro_ft": 5125,
            "gs_kt": 285.3, "on_ground": false, "by": "adsb",
        })
    );
    assert_eq!((&baw["first_seen"], &baw["last_seen"]), (&points[0]["ts"], &points[80]["ts"]));
    assert_eq!(
        (&results[1]["positions"], &results[1]["nearest"]["distance_m"]),
        (&json!(13), &json!(8743.0))
    );

    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    assert_eq!(baw["evidence_sha256"], captures[0].sha256.as_str());
    let evidence: Value = serde_json::from_slice(&ctx.blob(&captures[0].sha256).unwrap()).unwrap();
    assert_eq!(evidence["aircraft"][0]["positions"].as_array().unwrap().len(), 81);
    assert_eq!(
        evidence["aircraft"][0]["positions"][80],
        json!([1_797_810_510.0, 51.312_809, -0.562_21, 5125, 285.3, false, "adsb"])
    );
    let read = &evidence["source"]["snapshots"][0];
    assert_eq!(read["member"], "heatmap/47.bin.ttf");
    assert_eq!(read["positions_worldwide"], 776);
    let bytes = read["bytes"].as_array().unwrap();
    assert_eq!(bytes[1].as_u64().unwrap() - bytes[0].as_u64().unwrap(), REAL.len() as u64);
    assert_eq!(evidence["source"]["missing"], json!([]));
    assert!(ctx.emits().is_empty(), "nothing goes to the graph");
}

#[tokio::test]
async fn geo030_an_area_lists_those_there_longest_and_a_turnaround_has_both_callsigns() {
    let area = json!({"lat": null, "lon": null, "bbox": [-1, 51, 1, 52.5]});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), area.clone()).await;
    result.unwrap();
    let results = ctx.results();
    let counts: Vec<u64> = results.iter().map(|r| r["positions"].as_u64().unwrap()).collect();
    assert!(counts.is_sorted_by(|a, b| a >= b), "{counts:?}");
    let pegasus = results.iter().find(|r| r["icao24"] == "4b906c").unwrap();
    assert_eq!(pegasus["callsigns"], json!(["PGT1533", "PGT1534"]));
    assert_eq!(pegasus["nearest"], Value::Null);
    let vehicle = results.iter().find(|r| r["icao24"] == "43bff0").unwrap();
    assert_eq!((&vehicle["callsigns"], &vehicle["squawks"]), (&json!(["LEADER 5"]), &json!([])));

    let mut few = area;
    few["max_results"] = json!(1);
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), few).await;
    let message = result.unwrap().message;
    assert!(message.contains(&format!("{} aircraft, the 1 longest there listed", counts.len())), "{message}");
    assert_eq!(ctx.results().len(), 1);
}

#[tokio::test]
async fn geo030_a_long_stay_is_thinned_in_the_result_and_whole_in_the_evidence() {
    let snapshots = [
        (45, moved(datetime!(2026-12-20 22:30 UTC))),
        (46, moved(datetime!(2026-12-20 23:00 UTC))),
        (47, REAL.to_vec()),
    ]
    .into();
    let stansted = json!({"lat": 51.885, "lon": 0.235, "from": "2026-12-20T22:30:00Z"});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &snapshots, &[])), stansted).await;
    result.unwrap();
    let results = ctx.results();
    let parked = results.iter().find(|r| r["icao24"] == "4b906c").unwrap();
    let positions = parked["positions"].as_u64().unwrap();
    assert!(positions > 200, "{positions}");
    let points = parked["points"].as_array().unwrap();
    assert_eq!(points.len(), 200);
    assert_eq!((&points[0]["ts"], &points[199]["ts"]), (&parked["first_seen"], &parked["last_seen"]));
    assert!(points.is_sorted_by(|a, b| a["ts"].as_str() < b["ts"].as_str()), "each once, in order");
    let evidence: Value = serde_json::from_slice(&ctx.blob(&ctx.captures()[0].sha256).unwrap()).unwrap();
    let kept = evidence["aircraft"].as_array().unwrap().iter().find(|a| a["icao24"] == "4b906c").unwrap();
    assert_eq!(kept["positions"].as_array().unwrap().len() as u64, positions);
}

#[tokio::test]
async fn geo030_how_a_position_is_known_is_said() {
    let balkans = json!({"lat": null, "lon": null, "bbox": [21, 45, 26, 49]});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), balkans).await;
    result.unwrap();
    let results = ctx.results();
    assert_eq!(
        (&results[0]["callsigns"], &results[0]["points"][0]["by"]),
        (&json!(["UAL91"]), &json!("mlat"))
    );
    let ring = json!([[-151, 61], [-149, 61], [-149, 62], [-151, 62], [-151, 61]]);
    let alaska = json!({"lat": null, "lon": null, "polygon": {"type": "Polygon", "coordinates": [ring]}});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), alaska).await;
    result.unwrap();
    let radar = &ctx.results()[0];
    assert_eq!((&radar["icao24"], &radar["callsigns"]), (&json!("~26fcc9"), &json!([])));
    assert_eq!((&radar["points"][0]["by"], &radar["positions"]), (&json!("tisb"), &json!(76)));
}

#[tokio::test]
async fn geo030_a_run_reads_only_the_snapshots_it_needs_wherever_they_lie() {
    for order in [Order::First, Order::Middle, Order::Last] {
        for cut in [None, Some(20_000_001)] {
            let tar = tar(order, &real(), &[]);
            let size = tar.len();
            let server = GitHub { cut, ..GitHub::one(tar) }.start().await;
            let ctx = context(&server);
            adapter().run(&ctx, input(json!({}))).await.unwrap();
            assert_eq!(seen(&ctx), ["405bfb", "4d2234"], "{order:?} {cut:?}");
            let read: usize = server
                .requests()
                .iter()
                .filter(|r| r.target.starts_with(STORE))
                .map(|r| {
                    let (from, to) = r.header("range").unwrap()["bytes=".len()..].split_once('-').unwrap();
                    to.parse::<usize>().unwrap() - from.parse::<usize>().unwrap() + 1
                })
                .sum();
            println!("{order:?} {cut:?}: {} requests, {read} of {size} bytes", server.requests().len());
            // The search costs the same some 10 to 20 MB in a file 50 times as big.
            assert!(read < if order == Order::First { 100_000 } else { 25_000_000 }, "{order:?}: {read}");
        }
    }
}

#[tokio::test]
async fn geo030_a_window_over_midnight_reads_both_days() {
    let next = datetime!(2026-12-21 00:00 UTC);
    let github = GitHub {
        lists: [(2026, list(&[("2026-12-21", &[("prod-0", 3000)]), ("2026-12-20", &[("prod-0", 3377)])]))]
            .into(),
        releases: [
            ("v2026.12.20-planes-readsb-prod-0".to_owned(), tar(Order::First, &real(), &[])),
            (
                "v2026.12.21-planes-readsb-prod-0".to_owned(),
                tar(Order::First, &[(0, moved(next))].into(), &[]),
            ),
        ]
        .into(),
        cut: None,
    };
    let window = json!({"from": "2026-12-20T23:45:00Z", "to": "2026-12-21T00:04:30Z"});
    let (ctx, result) = run(github, window).await;
    result.unwrap();
    let baw = &ctx.results()[0];
    assert_eq!(baw["callsigns"], json!(["BAW59"]));
    let times: Vec<&str> =
        baw["points"].as_array().unwrap().iter().map(|p| p["ts"].as_str().unwrap()).collect();
    assert!(times.is_sorted());
    assert_eq!((times[0], *times.last().unwrap()), ("2026-12-20T23:45:00Z", "2026-12-21T00:04:20Z"));
}

#[tokio::test]
async fn geo030_what_one_release_lacks_comes_from_the_next() {
    let both = || GitHub {
        lists: [(2026, list(&[("2026-12-20", &[("staging-0", 3400), ("prod-0", 3377)])]))].into(),
        releases: [
            ("v2026.12.20-planes-readsb-prod-0".to_owned(), tar(Order::First, &HashMap::new(), &[47])),
            ("v2026.12.20-planes-readsb-staging-0".to_owned(), tar(Order::First, &real(), &[])),
        ]
        .into(),
        cut: None,
    };
    let (ctx, result) = run(both(), json!({})).await;
    result.unwrap();
    assert_eq!(seen(&ctx), ["405bfb", "4d2234"]);

    // A snapshot written while the server heard nobody is as good as none.
    let mut raw = snapshot::unpack(REAL).unwrap();
    raw.truncate(181 * 16);
    let mut github = both();
    let silent = tar(Order::First, &[(47, gzip(&raw))].into(), &[]);
    github.releases.insert("v2026.12.20-planes-readsb-prod-0".to_owned(), silent);
    let (ctx, result) = run(github, json!({})).await;
    result.unwrap();
    assert_eq!(seen(&ctx), ["405bfb", "4d2234"]);
}

#[tokio::test]
async fn geo030_a_gap_in_the_archive_is_named_and_is_not_an_empty_answer() {
    // A half hour the day lacks, beside one it has.
    let window = json!({"from": "2026-12-20T22:30:00Z"});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[45, 46])), window).await;
    let message = result.unwrap().message;
    assert!(message.contains("nothing for 2026-12-20 22:30 to 2026-12-20 23:30 (UTC)"), "{message}");
    assert_eq!(ctx.results().len(), 2);
    let evidence: Value = serde_json::from_slice(&ctx.blob(&ctx.captures()[0].sha256).unwrap()).unwrap();
    assert_eq!(evidence["source"]["missing"], json!(["2026-12-20T22:30:00Z", "2026-12-20T23:00:00Z"]));

    // A day it lacks altogether, and one that can't be out yet.
    let day = json!({"from": "2026-05-06T10:00:00Z", "to": "2026-05-06T11:00:00Z"});
    let (ctx, result) = run(GitHub::one(Vec::new()), day).await;
    let summary = result.unwrap();
    assert_eq!(summary.message, "The archive has nothing for 2026-05-06 10:00 to 2026-05-06 11:00 (UTC)");
    assert_eq!((summary.results, ctx.captures().len()), (0, 0));
    let now = OffsetDateTime::now_utc();
    let text = |at: OffsetDateTime| {
        at.replace_nanosecond(0).unwrap().format(&time::format_description::well_known::Rfc3339).unwrap()
    };
    let today = json!({"from": text(now - time::Duration::MINUTE), "to": text(now)});
    let (_, result) = run(GitHub::one(Vec::new()), today).await;
    assert!(result.unwrap().message.contains("isn't in the archive yet"));
    let future = json!({"from": "2999-01-01T00:00:00Z", "to": "2999-01-01T01:00:00Z"});
    let (_, result) = run(GitHub::one(Vec::new()), future).await;
    assert_eq!(result.unwrap_err().class, ErrorClass::InvalidInput);

    // Nobody there is an answer, and kept.
    let nowhere = json!({"lat": -60, "lon": -140});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real(), &[])), nowhere).await;
    let summary = result.unwrap();
    assert!(summary.message.starts_with("No aircraft in the archive there and then; "));
    assert_eq!((summary.results, ctx.captures().len()), (0, 1));
}

#[tokio::test]
async fn geo030_the_last_days_of_a_year_are_filed_under_the_next() {
    let day = datetime!(2025-12-31 23:30 UTC);
    let github = GitHub {
        lists: [
            (2025, list(&[("2025-12-30", &[("prod-0", 3000)])])),
            (2026, list(&[("2025-12-31", &[("prod-0", 3000)])])),
        ]
        .into(),
        releases: [(
            "v2025.12.31-planes-readsb-prod-0".to_owned(),
            tar(Order::First, &[(47, moved(day))].into(), &[]),
        )]
        .into(),
        cut: None,
    };
    let window = json!({"from": "2025-12-31T23:30:00Z", "to": "2026-01-01T00:00:00Z"});
    let (ctx, result) = run(github, window).await;
    result.unwrap();
    assert_eq!(seen(&ctx), ["405bfb", "4d2234"]);
}

#[tokio::test]
async fn geo030_an_address_that_runs_out_is_asked_for_again_and_a_passing_failure_too() {
    let github = GitHub::one(tar(Order::First, &real(), &[]));
    let stored = AtomicUsize::new(0);
    let server = ScriptedServer::start(move |request| {
        if request.target.starts_with(STORE) {
            match stored.fetch_add(1, Ordering::SeqCst) {
                3 => return Reply::status(403),
                5 => return Reply::status(503),
                _ => {}
            }
        }
        github.answer(request)
    })
    .await
    .unwrap();
    let ctx = context(&server);
    adapter().run(&ctx, input(json!({}))).await.unwrap();
    assert_eq!(ctx.results().len(), 2);
}

#[tokio::test]
async fn geo030_a_file_that_is_no_snapshot_ends_the_run_without_results() {
    let mut other = snapshot::unpack(REAL).unwrap();
    other.pop();
    let files = [b"not gzip".to_vec(), gzip(&other), gzip(&[0; 160]), moved(datetime!(2026-12-20 23:00 UTC))];
    for file in files {
        let (ctx, result) = run(GitHub::one(tar(Order::First, &[(47, file)].into(), &[])), json!({})).await;
        let error = result.unwrap_err();
        assert_eq!(error.class, ErrorClass::ParseError);
        // The one to leave out of the next window.
        assert!(error.message.contains("from 2026-12-20T23:30:00Z"), "{error}");
        assert!(ctx.results().is_empty() && ctx.captures().is_empty());
    }
}

#[test]
fn geo030_a_damaged_snapshot_is_an_error_or_an_answer_and_never_a_crash() {
    let start = ms(REAL_START);
    let place = Place::Bbox([-180.0, -90.0, 180.0, 90.0]);
    let all = (start, start + HALF_HOUR_MS);
    let good = snapshot::unpack(REAL).unwrap();
    let mut seed = 7_u64;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(seed >> 33).unwrap() % below
    };
    for _ in 0..200 {
        let mut raw = good.clone();
        for _ in 0..20 {
            let at = random(raw.len());
            raw[at] = u8::try_from(random(256)).unwrap();
        }
        let _ = snapshot::read(&raw, start, &place, all, 1000);
        let mut packed = REAL.to_vec();
        packed.truncate(random(packed.len()));
        assert!(snapshot::unpack(&packed).is_err());
    }
    // A slice with the latest time there is.
    let mut raw = good.clone();
    let marker = 0x0e7f_7c9d_u32.to_le_bytes();
    let last = raw.chunks_exact_mut(16).filter(|r| r[..4] == marker).last().unwrap();
    last[4..12].copy_from_slice(&[0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff, 0xff]);
    assert!(snapshot::read(&raw, start, &place, all, 1000).unwrap().positions() < 776);
    assert_eq!(snapshot::read(&good, start, &place, all, 775).unwrap_err().class, ErrorClass::InvalidInput);
}

/// A half hour in which one aircraft over London has this many positions.
fn crowded(from: OffsetDateTime, positions: usize) -> Vec<u8> {
    let raw = snapshot::unpack(&moved(from)).unwrap();
    let marker = raw.chunks_exact(16).find(|r| r[..4] == 0x0e7f_7c9d_u32.to_le_bytes()).unwrap();
    let mut one = [0_u8; 16];
    one[..4].copy_from_slice(&0x40_5bfb_u32.to_le_bytes());
    one[4..8].copy_from_slice(&51_470_000_i32.to_le_bytes());
    one[8..12].copy_from_slice(&(-454_000_i32).to_le_bytes());
    gzip(&[marker, &one.repeat(positions)].concat())
}

#[tokio::test]
async fn geo030_a_search_with_too_many_positions_ends_and_says_so() {
    // Neither half hour is too much alone.
    let real = [
        (46, crowded(datetime!(2026-12-20 23:00 UTC), 200_000)),
        (47, crowded(datetime!(2026-12-20 23:30 UTC), 200_000)),
    ];
    let window = json!({"from": "2026-12-20T23:00:00Z", "to": "2026-12-21T00:00:00Z"});
    let (ctx, result) = run(GitHub::one(tar(Order::First, &real.into(), &[])), window).await;
    let error = result.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("search a smaller area"), "{error}");
    assert!(ctx.results().is_empty() && ctx.captures().is_empty());
}

#[tokio::test]
async fn geo030_a_cancelled_run_stops() {
    let server = GitHub::one(Vec::new()).start().await;
    let ctx = context(&server);
    ctx.cancelled.set();
    assert!(is_cancelled(&adapter().run(&ctx, input(json!({}))).await.unwrap_err()));
}

#[test]
fn geo030_a_window_takes_the_slices_that_may_hold_a_position_of_it() {
    let start = ms(REAL_START);
    let place = Place::Bbox([-180.0, -90.0, 180.0, 90.0]);
    let raw = snapshot::unpack(REAL).unwrap();
    let found = snapshot::read(&raw, start, &place, (start, start + HALF_HOUR_MS), 776).unwrap();
    assert_eq!((found.positions(), found.in_file, found.aircraft.len()), (776, 776, 7));
    // Only slices that may hold a position of the window: one that began up to 10 seconds before it.
    let found = snapshot::read(&raw, start, &place, (start + 15_000, start + 20_001), 776).unwrap();
    let times: Vec<i64> =
        found.aircraft.values().flat_map(|a| &a.positions).map(|p| p.ts_ms - start).collect();
    assert!(times.iter().all(|t| [10_000, 20_000].contains(t)) && times.contains(&10_000));
}

#[test]
fn adapter_toml_agrees_with_doc_11() {
    let meta = adapter().meta().clone();
    assert_eq!((meta.name.as_str(), meta.egress.default_route.as_str()), ("geo_adsb_archive", "direct"));
    let rate = &meta.rate_limit;
    assert_eq!((rate.rate, rate.per_seconds, rate.burst, rate.concurrency), (20.0, 1.0, 40, 1));
    let doc =
        std::fs::read_to_string(format!("{}/../../docs/11-data-sources.md", env!("CARGO_MANIFEST_DIR")))
            .unwrap();
    let rows: Vec<&str> = doc.lines().filter(|l| l.contains("| `geo_adsb_archive`")).collect();
    let [row] = rows[..] else { panic!("one row") };
    assert!(row.contains("20 requests a second (burst 40), one run at a time"), "{row}");
}

/// Real days: one whose tar begins with the snapshots, one with them behind the traces, and the
/// oldest format still in use (a position each 30 seconds).
#[tokio::test]
#[ignore = "live: raw.githubusercontent.com, github.com, release-assets.githubusercontent.com"]
async fn canary_aircraft_around_heathrow_on_past_days() {
    #[allow(clippy::disallowed_methods)] // a live canary's own client, outside CI
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let hours = [
        ("2026-12-20T08:00:00Z", "2026-12-20T09:00:00Z"),
        ("2025-10-10T08:00:00Z", "2025-10-10T09:00:00Z"),
        ("2025-06-10T08:00:00Z", "2025-06-10T08:30:00Z"),
        ("2023-10-15T08:00:00Z", "2023-10-15T08:30:00Z"),
        ("2023-03-15T08:00:00Z", "2023-03-15T08:30:00Z"),
    ];
    for (from, to) in hours {
        let ctx = FakeContext::new(&adapter()).with_http(client.clone(), client.clone());
        let begun = std::time::Instant::now();
        let summary = adapter().run(&ctx, input(json!({"from": from, "to": to}))).await.unwrap();
        let found = ctx.results();
        println!("{from}: {} ({} s, {} requests)", summary.message, begun.elapsed().as_secs(), ctx.tokens());
        for r in found.iter().take(3) {
            println!("  {} {} {} {}", r["icao24"], r["callsigns"], r["positions"], r["nearest"]);
        }
        assert!(found.len() > 20, "{from}: {} aircraft", found.len());
        assert!(!summary.message.contains("nothing for"));
    }
}
