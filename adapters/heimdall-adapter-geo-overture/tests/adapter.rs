//! `geo_overture` on the SDK's `FakeContext` (04 §8, 08 §2), against a small stand-in for the bucket
//! (`common`), reached as the run's proxy because the adapter refuses loopback addresses. The real
//! files are read by the canary in `live.rs`.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Asked, Bucket, ENDPOINT, RELEASE, Row};
use heimdall_adapter_geo_overture::{ATTRIBUTION, OvertureHit, OvertureInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, ErrorClass, RunContext, RunSummary, is_cancelled,
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const SEGMENT: &str = "theme=transportation/type=segment";
const WATER: &str = "theme=base/type=water";
const INFRASTRUCTURE: &str = "theme=base/type=infrastructure";
const LAND_USE: &str = "theme=base/type=land_use";
const BUILDING: &str = "theme=buildings/type=building";
const PLACE: &str = "theme=places/type=place";
const COUNTRIES: &str = "theme=divisions/type=division_area";

/// A railway from west to east at a latitude, 0.02° (1.43 km) long with its middle at `lon`.
fn rail(lon: f64, lat: f64) -> Row {
    Row::line(&[[lon - 0.01, lat], [lon + 0.01, lat]]).way("rail", "standard_gauge")
}

/// The middle tenth, 143 m, is a bridge.
fn bridge(lon: f64, lat: f64) -> Row {
    rail(lon, lat).flag(&["is_bridge"], Some([0.45, 0.55]))
}

/// The country ZZ is the square from 10° to 11° east and 50° to 51° north. A river runs north along
/// 10.5°, another along 11.2° in the country beside it.
fn world() -> Bucket {
    let river = |lon: f64, name: &str| {
        let course: Vec<_> = (0..=40).map(|i| [lon, 50.0 + f64::from(i) / 40.0]).collect();
        Row::line(&course).text("class", "river").text("name", name).tag("waterway", "river")
    };
    let bucket = Bucket::default();
    bucket.put("release/2026-11-18.0/theme=base/type=water/old.parquet", "1", b"an older release".to_vec());
    bucket.table(
        SEGMENT,
        "part-0",
        &[
            vec![
                bridge(10.5, 50.2)
                    .text("name", "Main line")
                    .osm("w1@1", Some([0.0, 0.44]))
                    .osm("w2@7", Some([0.44, 1.0])),
                // Its second track, 11 m to the north.
                bridge(10.5, 50.2001).osm("w3@1", None),
                // Over the river without a bridge (a tunnel), and a bridge over something else.
                rail(10.5, 50.3).flag(&["is_tunnel"], None),
                bridge(10.3, 50.3),
                // Without trains; a road.
                bridge(10.5, 50.4).flag(&["is_abandoned"], None),
                Row::line(&[[10.49, 50.45], [10.51, 50.45]])
                    .way("road", "primary")
                    .flag(&["is_bridge"], None),
            ],
            vec![
                // A bridge in two parts of 72 m that meet over the river, and a short one alone.
                Row::line(&[[10.49, 50.6], [10.5, 50.6]])
                    .way("rail", "unknown")
                    .flag(&["is_bridge"], Some([0.9, 1.0]))
                    .osm("w4@2", None),
                Row::line(&[[10.5, 50.6], [10.51, 50.6]])
                    .way("rail", "unknown")
                    .flag(&["is_bridge"], Some([0.0, 0.1]))
                    .osm("w5@2", None),
                Row::line(&[[10.4998, 50.7], [10.5003, 50.7]])
                    .way("rail", "standard_gauge")
                    .flag(&["is_bridge"], None),
            ],
        ],
    );
    bucket.table(SEGMENT, "part-1", &[vec![bridge(11.2, 50.2)]]);
    bucket.table(SEGMENT, "part-2", &[vec![bridge(-70.0, -33.0)]]);
    bucket.table(WATER, "part-0", &[vec![river(10.5, "Zett")], vec![river(11.2, "Elsewhere")]]);
    bucket.table(
        COUNTRIES,
        "part-0",
        &[
            vec![
                Row::area(11.0, 50.0, 12.0, 51.0).way("country", "land").text("country", "ZY"),
                Row::area(10.2, 50.2, 10.3, 50.3).way("region", "land").text("country", "ZZ"),
            ],
            vec![Row::area(10.0, 50.0, 11.0, 51.0).way("country", "land").text("country", "ZZ")],
        ],
    );
    bucket
}

struct Bench {
    server: ScriptedServer,
    bucket: Bucket,
    dir: tempfile::TempDir,
}

impl Bench {
    async fn new() -> Self {
        Self::with(world(), |bucket, request| bucket.answer(request)).await
    }

    async fn with(
        bucket: Bucket,
        answer: impl Fn(&Bucket, &SeenRequest) -> Reply + Send + Sync + 'static,
    ) -> Self {
        let served = bucket.clone();
        let server = ScriptedServer::start(move |r| answer(&served, r)).await.unwrap();
        Self { server, bucket, dir: tempfile::tempdir().unwrap() }
    }

    fn context(&self, config: Value) -> FakeContext {
        let mut all = Adapter::meta(&adapter()).config.clone();
        all.insert("endpoint".to_owned(), json!(ENDPOINT));
        all.extend(config.as_object().unwrap().clone());
        FakeContext::new(&adapter())
            .with_config(all)
            .with_proxy_http(&self.server.url())
            .with_cache(self.dir.path())
    }

    async fn run(&self, raw: Value) -> (FakeContext, Result<RunSummary, AdapterError>) {
        let ctx = self.context(json!({}));
        let result = run(&ctx, raw).await;
        (ctx, result)
    }

    fn asked(&self) -> Vec<Asked> {
        self.server.requests().iter().map(Bucket::asked).collect()
    }
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, OvertureInput::validate(&raw).unwrap()).await
}

fn hits(ctx: &FakeContext) -> Vec<OvertureHit> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

fn evidence(ctx: &FakeContext) -> Value {
    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    serde_json::from_slice(&ctx.blob(&captures[0].sha256).unwrap()).unwrap()
}

/// Rail bridges over rivers in ZZ, with `extra` on top.
fn bridges(extra: Value) -> Value {
    let mut raw = json!({
        "constraint": {"kind": "near_feature", "value": {
            "tags": {"railway": "rail", "bridge": "yes"},
            "distance_m": 200,
            "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 30}],
        }},
        "country": "ZZ",
    });
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    raw
}

fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not {b}");
}

#[tokio::test]
async fn geo029_finds_the_bridges_of_a_country_that_cross_a_river() {
    let bench = Bench::new().await;
    let (ctx, result) = bench.run(bridges(json!({}))).await;
    let summary = result.unwrap();
    assert_eq!((summary.results, summary.evidence), (3, 1));
    assert!(summary.message.starts_with("3 hits over "), "{}", summary.message);
    assert!(summary.message.contains("Overture 2026-12-16.0"), "{}", summary.message);

    // The two tracks at 50.2 are one place, the bridge in two parts is another, and the short one.
    let hits = hits(&ctx);
    let mut lats: Vec<f64> = hits.iter().map(|h| h.lat).collect();
    lats.sort_by(f64::total_cmp);
    for (lat, want) in lats.iter().zip([50.2, 50.6, 50.7]) {
        near(*lat, want, 0.0002);
    }
    let main = &hits[0];
    assert_eq!((main.rank, main.also, main.radius_m), (1, 1, 200.0));
    near(main.lon, 10.5, 1e-6);
    near(main.length_m.unwrap(), 142.4, 0.5);
    assert_eq!(main.feature, "segment: standard_gauge");
    // Of the two ways the segment is made of, the one that is the bridge.
    assert_eq!(main.name.as_deref(), Some("Main line"));
    assert_eq!(main.url.as_deref(), Some("https://www.openstreetmap.org/way/2"));
    let river = &main.near[0];
    assert_eq!((river.asked.as_str(), river.name.as_deref()), ("waterway=river", Some("Zett")));
    assert_eq!((river.distance_m, river.feature.as_deref()), (0.0, Some("river")));

    // What the solver reads.
    let file = evidence(&ctx);
    assert_eq!(file["search"]["complete"], true);
    assert_eq!(file["search"]["country"], "ZZ");
    assert_eq!(file["search"]["searched"]["type"], "MultiPolygon");
    assert_eq!(file["search"]["constraint"]["value"]["distance_m"], 200.0);
    assert_eq!(file["source"]["release"], RELEASE);
    assert_eq!(file["source"]["attribution"], ATTRIBUTION);
    let first = &file["features"][0];
    assert_eq!(first["geometry"]["coordinates"], json!([main.lon, main.lat]));
    assert_eq!(first["properties"]["rank"], 1);
    let capture = &ctx.captures()[0];
    assert_eq!(capture.options.mime.as_deref(), Some("application/geo+json"));
    let transform = capture.options.transform.as_ref().unwrap();
    assert_eq!((&transform["op"], &transform["release"]), (&json!("overture_search"), &json!(RELEASE)));

    // The file on another continent: its end is looked at, and nothing else of it is read.
    let far = |a: &&Asked| matches!(a, Asked::Part(key, _) if key.contains("segment/part-2"));
    assert_eq!(bench.asked().iter().filter(far).count(), 1);
    assert!(!bench.asked().iter().any(|a| matches!(a, Asked::List(p) if p.contains("2026-11-18"))));
}

#[tokio::test]
async fn geo029_a_bridge_is_measured_from_end_to_end() {
    let bench = Bench::new().await;
    let (ctx, result) = bench.run(bridges(json!({"min_length_m": 100}))).await;
    assert!(result.unwrap().message.contains("can't rule a place out"));
    let mut found: Vec<(f64, f64)> = hits(&ctx).iter().map(|h| (h.lat, h.length_m.unwrap())).collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(found.len(), 2, "{found:?}");
    // Two parts of 71 m that meet are one bridge of 141 m; the one of 35 m is left out.
    near(found[1].0, 50.6, 1e-6);
    near(found[1].1, 141.2, 0.5);
    assert_eq!(evidence(&ctx)["search"]["complete"], false);
    let (ctx, result) = bench.run(bridges(json!({"min_length_m": 150}))).await;
    assert_eq!((result.unwrap().results, hits(&ctx).len()), (0, 0));
}

#[tokio::test]
async fn geo029_a_box_and_a_polygon_bound_the_search() {
    let bench = Bench::new().await;
    // The box holds the bridge abroad.
    let (ctx, result) = bench.run(bridges(json!({"country": null, "bbox": [11.0, 50.0, 12.0, 51.0]}))).await;
    result.unwrap();
    near(hits(&ctx)[0].lon, 11.2, 1e-6);
    assert_eq!(hits(&ctx).len(), 1);
    // A polygon with a hole around the northern two.
    let ring = |w: f64, s: f64, e: f64, n: f64| json!([[w, s], [e, s], [e, n], [w, n], [w, s]]);
    let area = json!({"type": "Polygon",
        "coordinates": [ring(10.0, 50.0, 11.0, 51.0), ring(10.4, 50.5, 10.6, 50.8)]});
    let (ctx, result) = bench.run(bridges(json!({"country": null, "polygon": area}))).await;
    result.unwrap();
    assert_eq!(hits(&ctx).len(), 1);
    near(hits(&ctx)[0].lat, 50.2, 0.0002);
    // Nothing there at all is an answer too, and one the solver may use.
    let (ctx, result) = bench.run(bridges(json!({"country": null, "bbox": [30.0, 0.0, 31.0, 1.0]}))).await;
    assert!(result.unwrap().message.contains("no such feature in the area"));
    assert_eq!(evidence(&ctx)["search"]["complete"], true);
    assert_eq!(evidence(&ctx)["features"], json!([]));
}

#[tokio::test]
async fn geo029_points_areas_buildings_and_places_are_found_too() {
    let bench = Bench::new().await;
    let bucket = &bench.bucket;
    let pole = |lon: f64, wood: &str| {
        Row::point([lon, 50.2]).text("class", "power_tower").tag("material", wood).tag("power", "tower")
    };
    bucket.table(
        INFRASTRUCTURE,
        "part-0",
        &[vec![pole(10.503, "wood"), pole(10.504, "steel"), pole(10.7, "wood")]],
    );
    let quarry = Row::area(10.51, 50.21, 10.53, 50.22).text("class", "quarry").tag("landuse", "quarry");
    bucket.table(LAND_USE, "part-0", &[vec![quarry.osm("r77@3", None)]]);
    let house = |lon: f64| Row::area(lon, 50.2002, lon + 0.0002, 50.2003);
    bucket.table(
        BUILDING,
        "part-0",
        &[vec![
            house(10.501).text("class", "church").osm("w9@1", None),
            house(10.502).from("Microsoft", "x"),
        ]],
    );
    let church = ["cultural", "place_of_worship", "christian_place_of_worship"];
    bucket.table(
        PLACE,
        "part-0",
        &[vec![
            Row::point([10.501, 50.2])
                .category("christian_place_of_worship", &church)
                .text("name", "St. Zett"),
            Row::point([10.5011, 50.2]).category("hotel", &["lodging", "hotel"]),
        ]],
    );
    let find = async |tags: Value| {
        let value = json!({"tags": tags, "distance_m": 100,
            "co_occurs": [{"tags": {"waterway": "river"}, "distance_m": 1000}]});
        let raw = json!({"constraint": {"kind": "near_feature", "value": value}, "country": "zz"});
        let (ctx, result) = bench.run(raw).await;
        result.unwrap();
        (hits(&ctx), evidence(&ctx)["search"]["complete"] == json!(true))
    };

    let (found, complete) = find(json!({"power": "tower", "material": "wood"})).await;
    assert_eq!((found.len(), complete), (1, true));
    assert_eq!((found[0].lon, found[0].length_m), (10.503, None));
    near(found[0].near[0].distance_m, 213.5, 0.5);

    let (found, complete) = find(json!({"landuse": "quarry"})).await;
    // It is far wider than 100 m, so one point doesn't stand for all of it.
    assert_eq!((found.len(), complete), (1, false));
    assert_eq!(found[0].url.as_deref(), Some("https://www.openstreetmap.org/relation/77"));
    near(found[0].lon, 10.51, 1e-6);

    let (found, _) = find(json!({"building": "church"})).await;
    assert_eq!((found.len(), found[0].feature.as_str()), (1, "building: church"));
    let (found, _) = find(json!({"building": "yes"})).await;
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].url, None, "not from OpenStreetMap");

    let (found, complete) = find(json!({"amenity": "place_of_worship", "religion": "christian"})).await;
    assert_eq!((found.len(), complete), (1, false));
    assert_eq!(found[0].name.as_deref(), Some("St. Zett"));
}

#[tokio::test]
async fn geo029_without_other_features_each_one_is_a_hit() {
    let bench = Bench::new().await;
    let value = json!({"tags": {"railway": "rail", "tunnel": "yes"}, "distance_m": 800});
    let raw = json!({"constraint": {"kind": "near_feature", "value": value}, "country": "ZZ"});
    let (ctx, result) = bench.run(raw).await;
    result.unwrap();
    let found = hits(&ctx);
    assert_eq!(found.len(), 1);
    near(found[0].lat, 50.3, 1e-9);
    near(found[0].lon, 10.5, 1e-6);
    assert_eq!(found[0].near, []);
    assert_eq!(evidence(&ctx)["search"]["complete"], true);
}

#[tokio::test]
async fn geo029_hits_beyond_the_list_still_reach_the_solver() {
    let bench = Bench::new().await;
    let (ctx, result) = bench.run(bridges(json!({"max_results": 1}))).await;
    assert!(result.unwrap().message.starts_with("3 hits, best 1 listed"));
    assert_eq!(hits(&ctx).len(), 1);
    let file = evidence(&ctx);
    assert_eq!((file["search"]["hits"].clone(), file["search"]["complete"].clone()), (json!(3), json!(true)));
    assert!(file["features"].as_array().unwrap().len() >= 3);
}

#[tokio::test]
async fn geo029_a_second_run_reads_from_the_cache_until_a_file_changes() {
    let bench = Bench::new().await;
    let (first, result) = bench.run(bridges(json!({}))).await;
    result.unwrap();
    let before = bench.asked().len();
    let (second, result) = bench.run(bridges(json!({}))).await;
    result.unwrap();
    assert_eq!(first.results(), second.results());
    let more = bench.asked().split_off(before);
    assert!(more.iter().all(|a| matches!(a, Asked::List(_))), "{more:?}");

    // The river moves away: a new version of the file, which the cache doesn't know.
    let gone = Row::line(&[[10.9, 50.0], [10.9, 51.0]]).text("class", "river").tag("waterway", "river");
    let key = format!("release/{RELEASE}/{WATER}/part-0.zstd.parquet");
    bench.bucket.put(&key, "2", common::parquet(&[vec![gone]]));
    let (ctx, result) = bench.run(bridges(json!({}))).await;
    result.unwrap();
    assert_eq!(hits(&ctx).len(), 0);

    // No room for a cache: nothing stays.
    let ctx = bench.context(json!({"cache_mb": 0}));
    run(&ctx, bridges(json!({}))).await.unwrap();
}

#[tokio::test]
async fn geo029_what_a_stopped_run_left_in_the_cache_goes_when_the_next_starts() {
    let bench = Bench::with(world(), |_, _| Reply::status(403)).await;
    let left = bench.dir.path().join("left");
    std::fs::write(&left, vec![0; 2_000_000]).unwrap();
    // The source refuses at once, so this run never reaches the tidying at its end.
    let ctx = bench.context(json!({"cache_mb": 1}));
    run(&ctx, bridges(json!({}))).await.unwrap_err();
    assert!(!left.exists());
}

#[tokio::test]
async fn geo029_a_search_over_the_cap_is_refused_with_the_amount() {
    let bench = Bench::new().await;
    let ctx = bench.context(json!({"max_read_mb": 0}));
    let error = run(&ctx, bridges(json!({}))).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("over the 0 MB a run may read"), "{}", error.message);
    assert!(!bench.asked().iter().any(|a| matches!(a, Asked::Part(..))));
    let error = bench.run(bridges(json!({"country": "XX"}))).await.1.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("no country XX"));
}

#[tokio::test]
async fn geo029_failures_of_the_source_are_told_apart() {
    // One request in passing fails and is asked again.
    let count = AtomicUsize::new(0);
    let bench = Bench::with(world(), move |bucket, request| {
        if count.fetch_add(1, Ordering::SeqCst) == 9 { Reply::status(500) } else { bucket.answer(request) }
    })
    .await;
    assert_eq!(bench.run(bridges(json!({}))).await.1.unwrap().results, 3);

    let refused = async |answer: fn(&Bucket, &SeenRequest) -> Reply| {
        let bench = Bench::with(world(), answer).await;
        bench.run(bridges(json!({}))).await.1.unwrap_err()
    };
    let error = refused(|_, _| Reply::status(403)).await;
    assert_eq!(error.class, ErrorClass::Blocked);
    let whole: fn(&Bucket, &SeenRequest) -> Reply = |bucket, request| match Bucket::asked(request) {
        Asked::List(_) => bucket.answer(request),
        Asked::Part(..) => Reply::ok("the whole file"),
    };
    assert_eq!(refused(whole).await.class, ErrorClass::ParseError);
    let broken: fn(&Bucket, &SeenRequest) -> Reply = |bucket, request| {
        let mut reply = bucket.answer(request);
        if matches!(Bucket::asked(request), Asked::Part(..)) {
            reply.body.fill(b'x');
        }
        reply
    };
    assert_eq!(refused(broken).await.class, ErrorClass::ParseError);

    let bench = Bench::new().await;
    let ctx = bench.context(json!({"release": "2020-01-01.0"}));
    // Not a release the bucket still has.
    let error = run(&ctx, bridges(json!({}))).await.unwrap_err();
    assert!(error.message.contains("release 2020-01-01.0"), "{}", error.message);
}

#[tokio::test]
async fn geo029_a_cancelled_run_stops() {
    let bench = Bench::new().await;
    let ctx = bench.context(json!({}));
    ctx.cancelled().set();
    assert!(is_cancelled(&run(&ctx, bridges(json!({}))).await.unwrap_err()));
    assert_eq!(ctx.results().len() + ctx.captures().len(), 0);
}
