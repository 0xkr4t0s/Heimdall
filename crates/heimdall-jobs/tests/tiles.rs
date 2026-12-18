//! `ctx.map_tile` over the worker's tile service (13 §8): source, encoding, URL and time come from
//! `heimdall-maps`' `TileService`, a tile the source lacks is None, and its errors pass through.
//! Only cached tiles are read here (no network in tests).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use heimdall_core::ErrorClass;
use heimdall_core::config::Settings;
use heimdall_jobs::context::Tiles;
use heimdall_maps::MapError;
use heimdall_maps::tiles::TileService;

const IMAGERY: &str = r#"{"terrain": {"url": "http://dem.example.org/{z}/{x}/{y}.png", "route": "direct",
    "max_zoom": 15, "encoding": "terrarium"},
    "sat": {"url": "http://tiles.example.org/{z}/{y}/{x}.jpg", "route": "direct", "max_zoom": 18}}"#;

fn jpeg() -> Vec<u8> {
    [b"\xff\xd8\xff\xe0".as_slice(), &[0u8; 64]].concat()
}

#[tokio::test]
async fn geo003_map_tile_reads_the_tile_service() {
    let tmp = tempfile::tempdir().unwrap();
    let settings = Settings::from_vars([
        ("HEIMDALL_EVIDENCE_DIR", tmp.path().display().to_string()),
        ("HEIMDALL_MAP__IMAGERY", IMAGERY.to_owned()),
    ])
    .unwrap();
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    let redis = redis::aio::ConnectionManager::new(redis::Client::open(url).unwrap())
        .await
        .expect("Redis for tests: docker compose -f deploy/docker-compose.test.yml up -d --wait");
    let svc = TileService::new(settings, redis);
    svc.cache.put("sat", 3, 1, 2, &jpeg()).unwrap();
    svc.cache.put("terrain", 9, 266, 180, &jpeg()).unwrap();
    svc.cache.put_absent("sat", 3, 0, 0).unwrap();

    // No source named: the first picture source (not the elevation one).
    let tile = svc.tile(None, 3, 1, 2).await.unwrap().unwrap();
    assert_eq!((tile.source.as_str(), tile.z, tile.x, tile.y), ("sat", 3, 1, 2));
    assert_eq!((tile.mime.as_str(), tile.encoding.as_str()), ("image/jpeg", "image"));
    assert_eq!(tile.url, "http://tiles.example.org/3/2/1.jpg");
    assert_eq!(tile.data, jpeg());
    assert!(tile.fetched_at.unix_timestamp() > 1_700_000_000);

    let dem = svc.tile(Some("terrain"), 9, 266, 180).await.unwrap().unwrap();
    assert_eq!(dem.encoding, "terrarium");

    assert_eq!(svc.tile(Some("sat"), 3, 0, 0).await.unwrap(), None);
    match svc.tile(Some("nope"), 3, 0, 0).await {
        Err(MapError::Adapter(e)) => assert_eq!(e.class, ErrorClass::NotConfigured),
        other => panic!("{other:?}"),
    }
    match svc.tile(Some("sat"), 30, 0, 0).await {
        Err(MapError::Adapter(e)) => assert_eq!(e.class, ErrorClass::InvalidInput),
        other => panic!("{other:?}"),
    }
}
