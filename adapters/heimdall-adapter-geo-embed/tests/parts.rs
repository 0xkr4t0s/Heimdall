//! The parts that make no request: the projection against PROJ, the real files' head and index footer
//! as recorded on 2026-12-22, and the arithmetic against the plain way of doing it.
#![allow(clippy::unwrap_used)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]

mod common;

use common::{Ground, Place};
use heimdall_adapter_geo_embed::cog::{self, HeadError};
use heimdall_adapter_geo_embed::index::{self, Bounds};
use heimdall_adapter_geo_embed::score::{self, Cosine, Spread};
use heimdall_adapter_geo_embed::utm::Utm;
use pretty_assertions::assert_eq;
use serde_json::Value;

fn recorded(raw: &[u8]) -> Vec<u8> {
    zstd::stream::decode_all(raw).unwrap()
}

// ---------- the projection ----------

#[test]
fn geo027_utm_agrees_with_proj_to_a_millimetre() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/utm.json")).unwrap();
    let rows = fixture["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 60);
    for row in rows {
        let n = |i: usize| row[i].as_f64().unwrap();
        let utm = Utm { zone: row[0].as_u64().unwrap() as u8, south: row[1].as_bool().unwrap() };
        let (east, north) = utm.forward(n(2), n(3));
        assert!((east - n(4)).abs() < 1e-3 && (north - n(5)).abs() < 1e-3, "{row}: {east} {north}");
        let (lon, lat) = utm.inverse(n(4), n(5));
        assert!((lon - n(2)).abs() < 1e-7 && (lat - n(3)).abs() < 1e-8, "{row}: {lon} {lat}");
    }
}

#[test]
fn utm_zones_come_from_their_epsg_code() {
    assert_eq!(Utm::from_epsg("EPSG:32634"), Some(Utm { zone: 34, south: false }));
    assert_eq!(Utm::from_epsg("EPSG:32701"), Some(Utm { zone: 1, south: true }));
    for other in ["EPSG:32600", "EPSG:32661", "EPSG:4326", "32634", ""] {
        assert_eq!(Utm::from_epsg(other), None, "{other}");
    }
}

// ---------- the real files ----------

#[test]
fn geo027_the_head_of_a_real_file_is_read() {
    let head = recorded(include_bytes!("fixtures/head_2024_34N.tiff.zst"));
    let file = cog::parse(&head).unwrap();
    assert_eq!((file.origin, file.south_up), ((418_080.0, 5_488_640.0), true));
    let levels: Vec<(usize, f64)> = file.levels.iter().map(|l| (l.width, l.resolution)).collect();
    assert_eq!(levels.len(), 14);
    assert_eq!(
        levels[..6],
        [(8192, 10.0), (4096, 20.0), (2048, 40.0), (1024, 80.0), (512, 160.0), (256, 320.0)]
    );
    assert_eq!(file.levels[0].range(0, 0), Some(998_001_239..998_001_239 + 645_771));
    // Tiles of a row lie one behind the other, eight bytes apart.
    let (a, b) = (file.levels[0].range(9, 5).unwrap(), file.levels[0].range(10, 5).unwrap());
    assert_eq!(b.start - a.end, 8);

    for cut in [10, 200, 5000, head.len() - 1] {
        assert!(matches!(cog::parse(&head[..cut]), Err(HeadError::Short(n)) if n > cut), "cut at {cut}");
    }
}

#[test]
fn geo027_the_real_index_is_searched_by_place() {
    let footer = recorded(include_bytes!("fixtures/index_footer.parquet.zst"));
    assert_eq!(index::footer(&footer[100..]).unwrap().unwrap_err(), footer.len());
    let meta = index::footer(&footer).unwrap().unwrap();
    let around = |lon: f64, lat: f64| {
        [Bounds { west: lon - 0.1, south: lat - 0.1, east: lon + 0.1, north: lat + 0.1 }]
    };
    let krakow = index::groups(&meta, &around(19.9, 50.0)).unwrap();
    let sydney = index::groups(&meta, &around(151.2, -33.9)).unwrap();
    assert!(!krakow.is_empty() && krakow.len() < meta.num_row_groups(), "{krakow:?}");
    assert!(!sydney.is_empty() && sydney != krakow, "{sydney:?}");
    // The columns read are a small part of a row group's 14 MB.
    let bytes: u64 = index::ranges(&meta, krakow[0]).unwrap().iter().map(|r| r.end - r.start).sum();
    assert!((100_000..3_000_000).contains(&bytes), "{bytes}");
}

#[test]
fn a_file_of_another_kind_is_refused_by_name() {
    let place = Place { utm: Utm { zone: 34, south: false }, west: 0.0, south: 0.0, south_up: true };
    let good = common::tiff(&place, 2024, |_, _, _| Ground::Field);
    let count = u64::from_le_bytes(good[16..24].try_into().unwrap()) as usize;
    let changed = |tag: u16, value: u16| {
        let mut file = good.clone();
        let at = (0..count).map(|i| 24 + 20 * i).find(|at| file[*at..at + 2] == tag.to_le_bytes()).unwrap();
        file[at + 12..at + 14].copy_from_slice(&value.to_le_bytes());
        match cog::parse(&file) {
            Err(HeadError::Bad(e)) => e.message,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(changed(259, 5), "satellite embedding file: compression 5, not zstd");
    assert_eq!(changed(277, 3), "satellite embedding file: values per pixel is 3, not 64");
    assert_eq!(changed(284, 1), "satellite embedding file: band layout is 1, not 2");
    assert!(cog::parse(&good).is_ok());
    assert!(matches!(cog::parse(b"<html><body>not here</body></html>"), Err(HeadError::Bad(_))));
    // An entry that points far outside the file doesn't make the reader ask for gigabytes.
    let mut wild = good.clone();
    wild[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(matches!(cog::parse(&wild), Err(HeadError::Bad(_))));
}

// ---------- the arithmetic ----------

struct Numbers(u64);

impl Numbers {
    fn next(&mut self, below: u64) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % below) as usize
    }
}

#[test]
fn geo027_box_sums_equal_adding_up_each_square() {
    let mut numbers = Numbers(7);
    for _ in 0..200 {
        let (cols, rows) = (1 + numbers.next(23), 1 + numbers.next(23));
        let window = 2 * numbers.next(14) + 1;
        let half = window / 2;
        let values: Vec<i32> = (0..cols * rows).map(|_| numbers.next(32_259) as i32 - 16_129).collect();
        let mut got = values.clone();
        score::box_sum(&mut got, cols, window);
        for r in 0..rows {
            for c in 0..cols {
                let mut want = 0;
                for y in r.saturating_sub(half)..(r + half + 1).min(rows) {
                    for x in c.saturating_sub(half)..(c + half + 1).min(cols) {
                        want += values[y * cols + x];
                    }
                }
                assert_eq!(got[r * cols + c], want, "{cols}×{rows}, window {window}, at {c}, {r}");
            }
        }
    }
}

#[test]
fn the_square_has_a_middle_and_is_never_empty() {
    let sizes = [(100.0, 10.0), (100.0, 20.0), (100.0, 80.0), (10.0, 320.0), (2000.0, 10.0), (30.0, 10.0)];
    assert_eq!(sizes.map(|(size, cell)| score::window(size, cell)), [11, 5, 1, 1, 201, 3]);
}

#[test]
fn geo027_a_cosine_is_built_up_band_by_band() {
    // Three cells of three bands; the patch is (3, 0, 4).
    let mut cosine = Cosine::to_patch(4);
    for (patch, band) in [(3, [6, 0, -3, 1]), (0, [0, 5, 0, 1]), (4, [8, 0, -4, 1])] {
        cosine.add_patch(patch, &band);
    }
    let got = cosine.finish(&[true, true, true, false]);
    assert_eq!(got[..3], [1.0, 0.0, -1.0]);
    assert!(got[3].is_nan(), "not scored");

    let mut cosine = Cosine::to_grid(2);
    cosine.add_grid(&[2, 1], &[4, 0]);
    cosine.add_grid(&[0, 0], &[0, 9]);
    assert_eq!(cosine.finish(&[true, true]), [1.0, 0.0]);
}

#[test]
fn a_cell_is_scored_when_half_of_its_square_has_data() {
    #[rustfmt::skip]
    let has = [
        true,  true,  false, false,
        true,  true,  false, false,
        true,  true,  false, true,
    ];
    let got = score::covered(&has, 4, 3);
    #[rustfmt::skip]
    let want = [
        false, false, false, false,
        true,  true,  false, false,
        false, false, false, false,
    ];
    assert_eq!(got, want);
}

#[test]
fn geo027_one_big_site_is_one_place_and_the_patchs_own_is_left_out() {
    let cols = 30;
    let mut scores = vec![0.2_f32; cols * 12];
    let mut site = |x: std::ops::Range<usize>, y: std::ops::Range<usize>, score: f32, top: f32| {
        for r in y.clone() {
            for c in x.clone() {
                scores[r * cols + c] = score;
            }
        }
        scores[y.start * cols + x.start] = top;
        y.start * cols + x.start
    };
    let own = site(1..5, 1..5, 0.95, 1.0);
    let big = site(10..20, 2..10, 0.8, 0.9);
    let small = site(25..27, 5..7, 0.7, 0.75);
    scores[0] = f32::NAN;
    let found = score::places(&scores, cols, 0.2, 3.0, Some((2.2, 2.9)), 10);
    let got: Vec<(usize, usize)> = found.iter().map(|p| (p.cell, p.cells)).collect();
    assert_eq!(got, [(big, 80), (small, 4)]);
    assert_eq!(score::places(&scores, cols, 0.2, 3.0, None, 1)[0].cell, own);
    // A patch outside the grid leaves nothing out.
    assert_eq!(score::places(&scores, cols, 0.2, 3.0, Some((-500.0, 9e9)), 10).len(), 3);
    assert_eq!(score::places(&[], 0, 0.2, 3.0, None, 10), []);
}

#[test]
fn the_spread_leaves_out_cells_without_a_score() {
    assert_eq!(Spread::new(&[f32::NAN]), None);
    let spread = Spread::new(&[0.4, f32::NAN, 0.1, 0.3, 0.2, 0.5]).unwrap();
    assert_eq!(spread.cells(), 5);
    assert_eq!([0.0, 0.5, 1.0].map(|q| spread.quantile(q) as f32), [0.1, 0.3, 0.5]);
    assert_eq!([0.1, 0.35, 0.9].map(|s| spread.percentile(s)), [0.0, 60.0, 100.0]);
}
