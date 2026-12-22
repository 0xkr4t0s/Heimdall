//! `geo_embed` on the SDK's `FakeContext` (04 §8, 08 §2), against a small stand-in for the bucket
//! (`common`), reached as the run's proxy because the adapter refuses loopback addresses. The real
//! files are read by the canary in `live.rs`.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Bucket, ENDPOINT, Ground, INDEX, Place};
use heimdall_adapter_geo_embed::utm::Utm;
use heimdall_adapter_geo_embed::{ATTRIBUTION, EmbedInput, Mode, OverheadLayer, OverheadMatch, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, ErrorClass, RunSummary, is_cancelled};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const ZONE: Utm = Utm { zone: 34, south: false };
const WEST: Place = Place { utm: ZONE, west: 500_000.0, south: 5_540_480.0, south_up: true };
/// The file beside it, with its rows the other way round.
const EAST: Place = Place { utm: ZONE, west: 502_560.0, south: 5_540_480.0, south_up: false };

/// Sites of 60 m radius, metres in zone 34N. The last was built in 2021.
const SITES: [(f64, f64); 4] =
    [(500_605.0, 5_541_005.0), (501_805.0, 5_542_205.0), (503_305.0, 5_541_505.0), (501_205.0, 5_541_605.0)];

fn world(lon: f64, lat: f64, year: i64) -> Ground {
    let (e, n) = ZONE.forward(lon, lat);
    let built = if year < 2021 { 3 } else { 4 };
    if SITES[..built].iter().any(|(x, y)| (e - x).hypot(n - y) < 60.0) {
        Ground::Site
    } else if n < 5_540_800.0 {
        Ground::Forest
    } else {
        Ground::Field
    }
}

fn place(site: usize) -> (f64, f64) {
    ZONE.inverse(SITES[site].0, SITES[site].1)
}

/// An area by its corners in metres.
fn area(zone: Utm, west: f64, south: f64, east: f64, north: f64) -> Value {
    let ((w, s), (e, n)) = (zone.inverse(west, south), zone.inverse(east, north));
    json!({"west": w, "south": s, "east": e, "north": n})
}

/// Most of both files, for 2020, looking for the first site.
fn similar(extra: Value) -> Value {
    let mut raw = area(ZONE, 500_100.0, 5_540_600.0, 505_000.0, 5_542_900.0);
    let (lon, lat) = place(0);
    let more = json!({"year": 2020, "patch_latitude": lat, "patch_longitude": lon, "size_m": 90});
    raw.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    raw
}

fn change(extra: Value) -> Value {
    let mut raw = similar(json!({"mode": "change", "year": 2021, "compare_year": 2020}));
    raw.as_object_mut().unwrap().retain(|k, _| !k.starts_with("patch"));
    raw.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    raw
}

struct Bench {
    server: ScriptedServer,
    bucket: Bucket,
    dir: tempfile::TempDir,
}

impl Bench {
    async fn new() -> Self {
        Self::with(Bucket::of(&[WEST, EAST], &[2020, 2021], world), |bucket, request| bucket.answer(request))
            .await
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
        // The stand-in's tiles are a sixteenth of the real ones' width.
        all.insert("max_tiles".to_owned(), json!(100));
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
}

async fn run(ctx: &FakeContext, raw: Value) -> Result<RunSummary, AdapterError> {
    adapter().run(ctx, EmbedInput::validate(&raw).unwrap()).await
}

fn results(ctx: &FakeContext) -> (OverheadLayer, Vec<OverheadMatch>) {
    let all = ctx.results();
    let layer = serde_json::from_value(all[0].clone()).unwrap();
    (layer, all[1..].iter().map(|r| serde_json::from_value(r.clone()).unwrap()).collect())
}

/// How far a result lies from a site, metres.
fn off(found: &OverheadMatch, site: usize) -> f64 {
    let (e, n) = ZONE.forward(found.longitude, found.latitude);
    (e - SITES[site].0).hypot(n - SITES[site].1)
}

fn parts(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

// ---------- a run ----------

#[tokio::test]
async fn geo027_places_that_look_like_the_patch_are_found() {
    let bench = Bench::new().await;
    let (ctx, summary) = bench.run(similar(json!({"max_results": 2}))).await;
    let summary = summary.unwrap();
    let (layer, places) = results(&ctx);
    assert_eq!((summary.results, summary.evidence), (3, 1));
    assert!(
        summary.message.starts_with("2 places most like the patch in 2020 (best 1.00"),
        "{}",
        summary.message
    );

    // Both other sites, one in each file; the patch's own isn't news.
    let near: BTreeSet<usize> = places.iter().map(|p| (1..3).find(|s| off(p, *s) < 20.0).unwrap()).collect();
    assert_eq!(near, BTreeSet::from([1, 2]));
    for (rank, p) in (1..).zip(&places) {
        assert_eq!((p.rank, p.mode, p.size_m), (rank, Mode::Similar, 90.0));
        assert!(p.score > 0.999 && p.percentile > 99.0, "{p:?}");
        assert!((0.005..0.03).contains(&p.area_km2), "about a disc of 60 m radius: {p:?}");
        assert_eq!(p.heat_sha256, layer.heat_sha256);
    }
    assert_eq!((layer.mode, layer.year, layer.compare_year), (Mode::Similar, 2020, None));
    assert_eq!((layer.resolution_m, layer.size_m, layer.covered_pct, layer.places), (10.0, 90.0, 100.0, 2));
    assert!(layer.median < 0.7, "{layer:?}");
    assert_eq!(layer.attribution, ATTRIBUTION);
    assert_eq!(ctx.entities().len(), 0, "results only");
}

#[tokio::test]
async fn geo027_the_heat_layer_is_evidence_that_names_what_it_was_made_from() {
    let bench = Bench::new().await;
    let raw = similar(json!({}));
    let (ctx, summary) = bench.run(raw.clone()).await;
    summary.unwrap();
    let (layer, places) = results(&ctx);
    let captures = ctx.captures();
    assert_eq!(captures.len(), 1);
    let options = &captures[0].options;
    assert_eq!(options.mime.as_deref(), Some("image/png"));
    assert_eq!(options.original_name.as_deref(), Some("overhead_similar_2020.png"));
    let record = options.transform.as_ref().unwrap();
    assert_eq!(record["op"], "overhead_embedding");
    assert_eq!(record["attribution"], ATTRIBUTION);
    assert_eq!(record["input"]["patch_latitude"], raw["patch_latitude"]);
    assert_eq!(record["places"].as_array().unwrap().len(), places.len());
    let sources = record["sources"].as_array().unwrap();
    let urls: BTreeSet<&str> = sources.iter().map(|s| s["url"].as_str().unwrap()).collect();
    let want = [WEST, EAST].map(|p| format!("{ENDPOINT}/{}", p.object(2020)));
    assert_eq!(urls, want.iter().map(String::as_str).collect());
    for s in sources {
        assert_eq!((&s["etag"], &s["md5"]), (&json!("\"1\""), &json!("3/J28Eg9La+DSCbawIux4g==")));
        assert_eq!(s["generation"], "1760188903276635");
        assert_eq!(s["read_sha256"].as_str().unwrap().len(), 64);
        assert!(!s["tiles"].as_array().unwrap().is_empty());
    }

    // Laid on the map by its corners, the picture is darkest where the sites are and clear elsewhere.
    let (w, n) = (layer.corners[0][0], layer.corners[0][1]);
    let (e, s) = (layer.corners[2][0], layer.corners[2][1]);
    assert_eq!([w, s, e, n], ["west", "south", "east", "north"].map(|k| raw[k].as_f64().unwrap()));
    let png = ctx.blob(&layer.heat_sha256).unwrap();
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    let mercator = |lat: f64| lat.to_radians().sin().atanh();
    let alpha = |lon: f64, lat: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x, y) = (
            ((lon - w) / (e - w) * f64::from(info.width)) as usize,
            ((mercator(n) - mercator(lat)) / (mercator(n) - mercator(s)) * f64::from(info.height)) as usize,
        );
        pixels[(y * info.width as usize + x) * 4 + 3]
    };
    for site in 0..3 {
        let (lon, lat) = place(site);
        assert!(alpha(lon, lat) > 220, "site {site}");
    }
    let (lon, lat) = place(3);
    assert_eq!(alpha(lon, lat), 0, "a field in 2020");
}

#[tokio::test]
async fn geo027_what_changed_between_two_years_is_found() {
    let bench = Bench::new().await;
    let (ctx, summary) = bench.run(change(json!({"max_results": 3}))).await;
    let summary = summary.unwrap();
    let (layer, places) = results(&ctx);
    assert_eq!(places.len(), 1, "nothing else changed: {places:?}");
    assert!(off(&places[0], 3) < 20.0, "{places:?}");
    assert!(places[0].score > 0.3, "{places:?}");
    assert_eq!((layer.compare_year, layer.median, layer.patch_latitude), (Some(2020), 0.0, None));
    assert!(
        summary.message.starts_with("1 places that changed most between 2020 and 2021"),
        "{}",
        summary.message
    );
}

#[tokio::test]
async fn geo027_the_patch_may_lie_outside_the_area() {
    let bench = Bench::new().await;
    let mut raw = similar(json!({"max_results": 1}));
    let only_east = area(ZONE, 502_700.0, 5_540_900.0, 505_000.0, 5_542_900.0);
    raw.as_object_mut().unwrap().extend(only_east.as_object().unwrap().clone());
    let (ctx, summary) = bench.run(raw).await;
    summary.unwrap();
    let (_, places) = results(&ctx);
    assert!(off(&places[0], 2) < 20.0 && places[0].score > 0.999, "{places:?}");
}

/// Two zones meet at 18° E; their files overlap there and are turned against each other.
#[tokio::test]
async fn geo027_an_area_across_two_zones_has_no_gap_and_no_double() {
    fn edge(lon: f64, lat: f64, _: i64) -> Ground {
        let (e, n) = ZONE.forward(18.0, 50.0);
        let (x, y) = ZONE.forward(lon, lat);
        let at = |dx: f64, dy: f64| (x - e - dx).hypot(y - n - dy) < 60.0;
        // One site on each side, one right on the line.
        if at(-500.0, 0.0) || at(500.0, 300.0) || at(0.0, -400.0) { Ground::Site } else { Ground::Field }
    }
    let file = |zone: u8| {
        let utm = Utm { zone, south: false };
        let (e, n) = utm.forward(18.0, 50.0);
        let down = |v: f64| (v / 10.0).floor() * 10.0 - 1280.0;
        Place { utm, west: down(e), south: down(n), south_up: true }
    };
    let bench = Bench::with(Bucket::of(&[file(33), file(34)], &[2020], edge), |b, r| b.answer(r)).await;
    let (e, n) = ZONE.forward(18.0, 50.0);
    let mut raw = area(ZONE, e - 900.0, n - 900.0, e + 900.0, n + 900.0);
    let (lon, lat) = ZONE.inverse(e - 500.0, n);
    let more =
        json!({"year": 2020, "patch_latitude": lat, "patch_longitude": lon, "size_m": 90, "max_results": 2});
    raw.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let (ctx, summary) = bench.run(raw).await;
    summary.unwrap();
    let (layer, places) = results(&ctx);
    assert_eq!(layer.covered_pct, 100.0);
    let mut found: Vec<(f64, f64)> = places
        .iter()
        .map(|p| ZONE.forward(p.longitude, p.latitude))
        .map(|(x, y)| (((x - e) / 50.0).round() * 50.0, ((y - n) / 50.0).round() * 50.0))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(found, [(0.0, -400.0), (500.0, 300.0)]);
    assert!(places.iter().all(|p| p.score > 0.98), "{places:?}");
}

#[tokio::test]
async fn geo027_places_without_data_are_not_scored() {
    fn coast(lon: f64, lat: f64, year: i64) -> Ground {
        if ZONE.forward(lon, lat).0 > 502_560.0 { Ground::Sea } else { world(lon, lat, year) }
    }
    let bench = Bench::with(Bucket::of(&[WEST, EAST], &[2020], coast), |b, r| b.answer(r)).await;
    let (ctx, summary) = bench.run(similar(json!({"max_results": 5}))).await;
    let message = summary.unwrap().message;
    let (layer, places) = results(&ctx);
    assert!((49.0..51.0).contains(&layer.covered_pct), "{layer:?}");
    assert!(message.ends_with("% of the area has data"), "{message}");
    assert!(places.iter().all(|p| ZONE.forward(p.longitude, p.latitude).0 < 502_560.0), "{places:?}");

    let (lon, lat) = place(2);
    let (_, at_sea) = bench.run(similar(json!({"patch_longitude": lon, "patch_latitude": lat}))).await;
    let error = at_sea.unwrap_err();
    assert_eq!(
        (error.class, error.message.as_str()),
        (ErrorClass::InvalidInput, "there is no data at the patch (water or a gap)")
    );

    // An area with nothing but sea is an answer, not a failure.
    let mut raw = change(json!({}));
    raw["year"] = json!(2020);
    raw["compare_year"] = json!(2021);
    raw.as_object_mut()
        .unwrap()
        .extend(area(ZONE, 600_000.0, 5_540_600.0, 601_000.0, 5_541_000.0).as_object().unwrap().clone());
    let (ctx, summary) = Bench::new().await.run(raw).await;
    let summary = summary.unwrap();
    assert_eq!((summary.message.as_str(), summary.results), ("no satellite embeddings cover this area", 0));
    assert!(ctx.captures().is_empty());
}

// ---------- how much is read ----------

#[tokio::test]
async fn geo027_cells_grow_until_the_area_fits_the_budget() {
    let bench = Bench::new().await;
    let ctx = bench.context(json!({"max_tiles": "8"}));
    run(&ctx, similar(json!({}))).await.unwrap();
    let (layer, places) = results(&ctx);
    // 32 tiles at 10 m, 8 at 20 m.
    assert_eq!((layer.resolution_m, layer.size_m), (20.0, 100.0));
    assert!(places.iter().any(|p| off(p, 1) < 40.0) && places.iter().any(|p| off(p, 2) < 40.0), "{places:?}");

    let asked = run(&ctx, similar(json!({"resolution_m": 10}))).await.unwrap_err();
    assert_eq!(asked.class, ErrorClass::InvalidInput);
    assert!(
        asked.message.starts_with("at 10 m cells this area takes 32 tiles a year, more than 8"),
        "{asked:?}"
    );
    run(&ctx, similar(json!({"resolution_m": 40}))).await.unwrap();
    assert_eq!(
        serde_json::from_value::<OverheadLayer>(
            ctx.results().into_iter().rfind(|r| r.get("scale").is_some()).unwrap()
        )
        .unwrap()
        .resolution_m,
        40.0
    );
}

#[tokio::test]
async fn too_big_an_area_is_refused_before_any_request() {
    let bench = Bench::new().await;
    let (_, result) = bench.run(similar(json!({"west": 10, "east": 14, "south": 48, "north": 50}))).await;
    let error = result.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.ends_with("more than 10000 km²: choose a smaller one"), "{error:?}");
    assert!(bench.server.requests().is_empty());
}

/// Small in square kilometres, but its grid would have billions of cells, nearly all over nothing.
#[tokio::test]
async fn too_long_an_area_is_refused_before_its_grid_is_made() {
    let bench = Bench::new().await;
    let (_, lat) = place(0);
    let strip = json!({"west": -60, "east": 100, "south": lat - 0.001, "north": lat + 0.001});
    for (cells, message) in [(json!(null), "even at the coarsest cells"), (json!(10), "for 10 m cells")] {
        let mut raw = similar(strip.clone());
        raw["resolution_m"] = cells;
        let error = bench.run(raw).await.1.unwrap_err();
        assert_eq!(error.class, ErrorClass::InvalidInput);
        assert!(error.message.contains("too big or too long"), "{error:?}");
        assert!(error.message.contains(message), "{error:?}");
    }
}

#[tokio::test]
async fn only_ranges_of_the_files_needed_are_asked_for() {
    let bench = Bench::new().await;
    let (ctx, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    let requests = bench.server.requests();
    assert_eq!(ctx.tokens(), requests.len(), "a token each");
    let mut objects = BTreeSet::new();
    for r in &requests {
        let (object, range) = Bucket::asked(r);
        assert_eq!(r.method, "GET");
        assert!(range.starts_with("bytes="), "{range}");
        assert!(!r.target.contains('?'), "nothing about the search is sent: {}", r.target);
        objects.insert(object);
    }
    let want = [INDEX.to_owned(), WEST.object(2020), EAST.object(2020)];
    assert_eq!(objects, want.into(), "no other year's files");
}

#[tokio::test]
async fn the_next_run_over_an_area_reads_it_from_the_cache() {
    let bench = Bench::new().await;
    let (first, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    let before = bench.server.requests().len();
    // Another patch and size, the same area: only what tells the files' versions is asked for.
    let (lon, lat) = place(1);
    let raw = similar(json!({"patch_longitude": lon, "patch_latitude": lat, "size_m": 50}));
    let (_, summary) = bench.run(raw).await;
    summary.unwrap();
    assert_eq!(bench.server.requests().len() - before, 3, "the index's end and two heads");
    let (again, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    assert_eq!(again.results(), first.results(), "the same from the cache, to the last digit");

    // A new version of a file is never read from the old one's parts.
    let object = WEST.object(2020);
    let moved: common::World = |lon, lat, year| match world(lon, lat, year) {
        Ground::Site if ZONE.forward(lon, lat).1 > 5_542_000.0 => Ground::Field,
        ground => ground,
    };
    bench.bucket.put(&object, "2", common::tiff(&WEST, 2020, moved));
    let (ctx, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    let (_, places) = results(&ctx);
    assert!(places.iter().all(|p| off(p, 1) > 100.0 || p.score < 0.9), "{places:?}");
}

#[tokio::test]
async fn the_cache_keeps_to_its_size_and_can_be_off() {
    let bench = Bench::new().await;
    let ctx = bench.context(json!({"cache_mb": 0}));
    run(&ctx, similar(json!({}))).await.unwrap();
    assert_eq!(parts(bench.dir.path()), 0);

    let (_, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    let all = parts(bench.dir.path());
    assert!(all > 100, "{all}");
    let size = |dir: &Path| -> u64 {
        std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().metadata().unwrap().len()).sum()
    };
    let half = size(bench.dir.path()) / 2;
    heimdall_adapter_geo_embed::fetch::trim(bench.dir.path(), half).unwrap();
    assert!(size(bench.dir.path()) <= half && parts(bench.dir.path()) > 0);
}

// ---------- when the source is trouble ----------

async fn failing(answer: impl Fn(&Bucket, &SeenRequest) -> Reply + Send + Sync + 'static) -> AdapterError {
    let bucket = Bucket::of(&[WEST, EAST], &[2020], world);
    Bench::with(bucket, answer).await.run(similar(json!({}))).await.1.unwrap_err()
}

#[tokio::test]
async fn a_request_that_fails_in_passing_is_asked_again() {
    let count = AtomicUsize::new(0);
    let bucket = Bucket::of(&[WEST, EAST], &[2020], world);
    let bench = Bench::with(bucket, move |b, r| match count.fetch_add(1, Ordering::SeqCst) {
        20 => Reply::status(503),
        30 => Reply::drop_connection(),
        _ => b.answer(r),
    })
    .await;
    let (ctx, summary) = bench.run(similar(json!({}))).await;
    summary.unwrap();
    assert_eq!(ctx.log_lines().iter().filter(|l| l.1 == "embed.retry").count(), 2);
}

#[tokio::test]
async fn refusals_have_their_class() {
    let down = failing(|_, _| Reply::status(503)).await;
    assert_eq!(
        (down.class, down.message.as_str()),
        (ErrorClass::SourceUnavailable, "satellite embeddings: HTTP 503")
    );

    let closed = failing(|_, _| Reply::status(403).body("<Code>UserProjectMissing</Code>")).await;
    assert_eq!(closed.class, ErrorClass::Blocked);
    assert!(closed.message.contains("can't be read without an account"), "{closed:?}");

    let busy = failing(|_, _| Reply::status(429).header("retry-after", "7")).await;
    assert_eq!(
        (busy.class, busy.retry_after),
        (ErrorClass::RateLimited, Some(std::time::Duration::from_secs(7)))
    );

    let whole = failing(|_, _| Reply::ok("the whole file")).await;
    assert_eq!(whole.class, ErrorClass::ParseError);

    let elsewhere = failing(|_, _| Reply::status(302).header("location", "http://169.254.169.254/")).await;
    assert_eq!(elsewhere.class, ErrorClass::SourceUnavailable, "a redirect is not followed");

    let not_an_index = failing(|_, r| {
        Reply::status(206).header("etag", "\"1\"").header("content-range", "bytes 0-9/10").body(
            match r.header("range") {
                Some(_) => "<html></html>",
                None => "",
            },
        )
    })
    .await;
    assert_eq!(not_an_index.message, "satellite embedding index: not a Parquet file");
}

#[tokio::test]
async fn a_file_that_changes_during_a_run_fails_it() {
    let error = failing(|b, r| {
        let (object, range) = Bucket::asked(r);
        // After its head is read, the file is another version.
        if object != INDEX && !range.starts_with("bytes=0-") { Reply::status(412) } else { b.answer(r) }
    })
    .await;
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    assert!(error.message.contains("changed while it was being read"), "{error:?}");
}

#[tokio::test]
async fn a_damaged_tile_fails_the_run() {
    let error = failing(|b, r| {
        let (object, range) = Bucket::asked(r);
        let reply = b.answer(r);
        if object == INDEX || range.starts_with("bytes=0-") {
            return reply;
        }
        let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        let length = to.parse::<usize>().unwrap() + 1 - from.parse::<usize>().unwrap();
        Reply::status(206)
            .header("etag", "\"1\"")
            .header("content-range", &format!("bytes {from}-{to}/999999999"))
            .body(vec![0; length])
    })
    .await;
    assert_eq!(error.class, ErrorClass::ParseError);
    assert!(error.message.starts_with("satellite embedding file: a tile can't be unpacked"), "{error:?}");
}

#[tokio::test]
async fn a_year_that_is_not_out_yet_is_named() {
    let bench = Bench::new().await;
    let (_, result) = bench.run(similar(json!({"year": 2030}))).await;
    let error = result.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert_eq!(error.message, "there are no embeddings for 2030 yet; the last year is 2021");
}

#[tokio::test]
async fn a_cancelled_run_stops_waiting() {
    let bucket = Bucket::of(&[WEST, EAST], &[2020], world);
    let slow = |b: &Bucket, r: &SeenRequest| b.answer(r).delay(std::time::Duration::from_secs(30));
    let bench = Bench::with(bucket, slow).await;
    let ctx = bench.context(json!({}));
    let cancelled = ctx.cancelled.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancelled.set();
    });
    let started = std::time::Instant::now();
    let error = run(&ctx, similar(json!({}))).await.unwrap_err();
    assert!(is_cancelled(&error), "{error:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

// ---------- the input ----------

fn problems(raw: Value) -> Vec<String> {
    EmbedInput::validate(&raw).unwrap_err().iter().map(|e| format!("{:?}: {}", e.loc, e.msg)).collect()
}

#[test]
fn the_two_searches_need_their_own_fields() {
    let mut raw = similar(json!({}));
    let read = EmbedInput::validate(&raw).unwrap();
    assert_eq!(
        (read.mode, read.size_m, read.resolution_m, read.max_results),
        (Mode::Similar, 90.0, None, 20)
    );
    assert_eq!(EmbedInput::validate(&read.dump().unwrap()).unwrap(), read);
    // The job form sends a choice as text.
    raw["resolution_m"] = json!("20");
    assert_eq!(EmbedInput::validate(&raw).unwrap().resolution_m, Some(20));

    raw.as_object_mut().unwrap().remove("patch_latitude");
    raw["compare_year"] = json!(2019);
    let got = problems(raw);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got[0].contains("patch_latitude") && got[1].contains("compare_year"), "{got:?}");

    assert_eq!(problems(change(json!({"compare_year": null}))).len(), 1);
    assert_eq!(problems(change(json!({"compare_year": 2021}))).len(), 1);
    assert_eq!(problems(change(json!({"patch_latitude": 50}))).len(), 1);
}

#[test]
fn bad_values_are_named() {
    let bad = |field: &str, value: Value| {
        let got = problems(similar(json!({field: value})));
        assert!(got.len() == 1 && got[0].contains(field), "{field}: {got:?}");
    };
    bad("east", json!(20.9));
    bad("north", json!(-79));
    bad("west", json!(-181));
    bad("year", json!(2016));
    bad("resolution_m", json!(30));
    bad("size_m", json!(5));
    bad("max_results", json!(0));
    bad("mode", json!("both"));
    bad("patch_longitude", json!("nan"));
    assert_eq!(problems(json!({})).len(), 5, "the area and the year");
    assert_eq!(problems(json!([])).len(), 1);
}

#[test]
fn the_schema_describes_every_field() {
    let schema = EmbedInput::json_schema();
    let input = EmbedInput::validate(&similar(json!({}))).unwrap().dump().unwrap();
    let names = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(names(&schema["properties"]), names(&input));
}
