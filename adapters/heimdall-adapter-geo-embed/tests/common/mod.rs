//! A small stand-in for the bucket: files laid out as the real ones are (BigTIFF, 64 bands, a tile
//! per band, zstd, coarser copies, rows from south to north), an index as the real one is, and a
//! server that answers range requests as Cloud Storage does. What the ground looks like comes from a
//! function of the place and the year.
#![allow(clippy::unwrap_used, dead_code)]
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use heimdall_adapter_geo_embed::utm::Utm;
use heimdall_adapter_sdk::testing::{Reply, SeenRequest};
use parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int64Type};
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use parquet::schema::parser::parse_message_type;

pub const ENDPOINT: &str = "http://store.example.com/bucket";
pub const INDEX: &str = "satellite_embedding/v1/annual/aef_index.parquet";
/// Pixels on a side of a file and of a tile (the real ones: 8,192 and 1,024).
pub const SIDE: usize = 256;
pub const TILE: usize = 64;

/// What is on the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ground {
    Field,
    Forest,
    Site,
    Sea,
}

impl Ground {
    /// A made-up embedding: each kind of ground its own direction. None at sea.
    fn values(self) -> [i8; 64] {
        let mut out = [0; 64];
        let mut state: u32 = match self {
            Ground::Field => 11,
            Ground::Forest => 22,
            Ground::Site => 33,
            Ground::Sea => return [-128; 64],
        };
        for v in &mut out {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v = ((state >> 16) % 121) as i8 - 60;
        }
        out
    }
}

pub type World = fn(lon: f64, lat: f64, year: i64) -> Ground;

/// One file: its zone, its south-west corner in metres, and whether its first row is the southernmost.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub utm: Utm,
    pub west: f64,
    pub south: f64,
    pub south_up: bool,
}

impl Place {
    pub fn side_m() -> f64 {
        SIDE as f64 * 10.0
    }

    pub fn bounds(&self) -> [f64; 4] {
        let (w, s, e, n) = (self.west, self.south, self.west + Self::side_m(), self.south + Self::side_m());
        let corners = [(w, s), (w, n), (e, s), (e, n)].map(|(x, y)| self.utm.inverse(x, y));
        let zone = f64::from(self.utm.zone) * 6.0 - 186.0;
        let lon =
            |f: fn(f64, f64) -> f64| corners.iter().map(|c| c.0).reduce(f).unwrap().clamp(zone, zone + 6.0);
        let lat = |f: fn(f64, f64) -> f64| corners.iter().map(|c| c.1).reduce(f).unwrap();
        [lon(f64::min), lat(f64::min), lon(f64::max), lat(f64::max)]
    }

    pub fn object(&self, year: i64) -> String {
        let zone = format!("{}{}", self.utm.zone, if self.utm.south { "S" } else { "N" });
        format!("satellite_embedding/v1/annual/{year}/{zone}/x{}_{}-0-0.tiff", self.west, self.south)
    }
}

/// A file's bytes.
pub fn tiff(place: &Place, year: i64, world: World) -> Vec<u8> {
    struct Copy {
        side: usize,
        parts: Vec<Vec<u8>>,
    }
    let mut copies = Vec::new();
    let mut side = SIDE;
    while side >= SIDE / 32 {
        let cell = Place::side_m() / side as f64;
        let across = side.div_ceil(TILE);
        let mut tiles = vec![vec![0_u8; TILE * TILE]; across * across * 64];
        for y in 0..side {
            for x in 0..side {
                let up = if place.south_up { y } else { side - 1 - y };
                let (lon, lat) = place
                    .utm
                    .inverse(place.west + (x as f64 + 0.5) * cell, place.south + (up as f64 + 0.5) * cell);
                let tile = y / TILE * across + x / TILE;
                let pixel = y % TILE * TILE + x % TILE;
                for (band, v) in world(lon, lat, year).values().into_iter().enumerate() {
                    tiles[band * across * across + tile][pixel] = v.cast_unsigned();
                }
            }
        }
        let parts = tiles.iter().map(|t| zstd::bulk::compress(t, 1).unwrap()).collect();
        copies.push(Copy { side, parts });
        side /= 2;
    }

    // The head: directories one after another, each followed by its long values.
    let long = |tag: u16, kind: u16, values: &[u64]| (tag, kind, values.to_vec());
    let origin_y = if place.south_up { place.south } else { place.south + Place::side_m() };
    let step = if place.south_up { 10.0 } else { -10.0_f64 };
    let mut matrix = [0.0_f64; 16];
    (matrix[0], matrix[3], matrix[5], matrix[7], matrix[15]) = (10.0, place.west, step, origin_y, 1.0);
    let size = |kind: u16| match kind {
        2 => 1,
        3 => 2,
        4 => 4,
        _ => 8,
    };
    let build = |starts: &[u64]| -> Vec<u8> {
        let mut out = b"II\x2b\0\x08\0\0\0\x10\0\0\0\0\0\0\0".to_vec();
        for (i, copy) in copies.iter().enumerate() {
            let mut at = starts[i];
            let offsets: Vec<u64> = copy
                .parts
                .iter()
                .map(|p| {
                    at += p.len() as u64;
                    at - p.len() as u64
                })
                .collect();
            let lengths: Vec<u64> = copy.parts.iter().map(|p| p.len() as u64).collect();
            let mut tags = vec![
                long(254, 4, &[u64::from(i > 0)]),
                long(256, 3, &[copy.side as u64]),
                long(257, 3, &[copy.side as u64]),
                long(258, 3, &[8; 64]),
                long(259, 3, &[50000]),
                long(277, 3, &[64]),
                long(284, 3, &[2]),
                long(322, 3, &[TILE as u64]),
                long(323, 3, &[TILE as u64]),
                long(324, 16, &offsets),
                long(325, 4, &lengths),
                long(339, 3, &[2; 64]),
            ];
            if i == 0 {
                tags.push((34264, 12, matrix.iter().map(|v| v.to_bits()).collect()));
            }
            tags.push((42113, 2, b"-128\0".iter().map(|b| u64::from(*b)).collect()));
            let mut extra = Vec::new();
            let behind = out.len() + 8 + tags.len() * 20 + 8;
            out.extend((tags.len() as u64).to_le_bytes());
            for (tag, kind, values) in &tags {
                let raw: Vec<u8> =
                    values.iter().flat_map(|v| v.to_le_bytes()[..size(*kind)].to_vec()).collect();
                out.extend(tag.to_le_bytes());
                out.extend(kind.to_le_bytes());
                out.extend((values.len() as u64).to_le_bytes());
                if raw.len() <= 8 {
                    let mut inline = [0; 8];
                    inline[..raw.len()].copy_from_slice(&raw);
                    out.extend(inline);
                } else {
                    out.extend(((behind + extra.len()) as u64).to_le_bytes());
                    extra.extend(raw);
                }
            }
            let next = if i + 1 < copies.len() { (behind + extra.len()) as u64 } else { 0 };
            out.extend(next.to_le_bytes());
            out.extend(extra);
        }
        out
    };
    // Coarsest copy first behind the head, as in a Cloud Optimized GeoTIFF.
    let mut at = build(&vec![0; copies.len()]).len() as u64;
    let mut starts = vec![0; copies.len()];
    for (i, copy) in copies.iter().enumerate().rev() {
        starts[i] = at;
        at += copy.parts.iter().map(|p| p.len() as u64).sum::<u64>();
    }
    let mut out = build(&starts);
    for copy in copies.iter().rev() {
        out.extend(copy.parts.concat());
    }
    out
}

/// The index: one row group per list of rows, with an outline column nobody reads.
pub fn index(groups: &[Vec<(Place, i64)>]) -> Vec<u8> {
    let columns = "OPTIONAL BYTE_ARRAY crs (UTF8); OPTIONAL BYTE_ARRAY path (UTF8); OPTIONAL INT64 year;
        OPTIONAL DOUBLE utm_west; OPTIONAL DOUBLE utm_south; OPTIONAL DOUBLE utm_east; OPTIONAL DOUBLE utm_north;
        OPTIONAL DOUBLE wgs84_west; OPTIONAL DOUBLE wgs84_south; OPTIONAL DOUBLE wgs84_east;
        OPTIONAL DOUBLE wgs84_north; OPTIONAL BYTE_ARRAY geom;";
    let schema = Arc::new(parse_message_type(&format!("message index {{ {columns} }}")).unwrap());
    let properties = WriterProperties::builder().set_compression(parquet::basic::Compression::SNAPPY).build();
    let mut out = Vec::new();
    let mut writer = SerializedFileWriter::new(&mut out, schema, Arc::new(properties)).unwrap();
    for rows in groups {
        let present = vec![1; rows.len()];
        let mut group = writer.next_row_group().unwrap();
        let texts: [Vec<String>; 2] = [
            rows.iter()
                .map(|(p, _)| format!("EPSG:32{}{:02}", if p.utm.south { 7 } else { 6 }, p.utm.zone))
                .collect(),
            rows.iter().map(|(p, y)| format!("gs://bucket/{}", p.object(*y))).collect(),
        ];
        for text in texts {
            let mut column = group.next_column().unwrap().unwrap();
            let values: Vec<ByteArray> = text.iter().map(|t| t.as_str().into()).collect();
            column.typed::<ByteArrayType>().write_batch(&values, Some(&present), None).unwrap();
            column.close().unwrap();
        }
        let mut column = group.next_column().unwrap().unwrap();
        let years: Vec<i64> = rows.iter().map(|(_, y)| *y).collect();
        column.typed::<Int64Type>().write_batch(&years, Some(&present), None).unwrap();
        column.close().unwrap();
        for k in 0..8 {
            let values: Vec<f64> = rows
                .iter()
                .map(|(p, _)| {
                    let m = Place::side_m();
                    match k {
                        0 => p.west,
                        1 => p.south,
                        2 => p.west + m,
                        3 => p.south + m,
                        _ => p.bounds()[k - 4],
                    }
                })
                .collect();
            let mut column = group.next_column().unwrap().unwrap();
            column.typed::<DoubleType>().write_batch(&values, Some(&present), None).unwrap();
            column.close().unwrap();
        }
        let mut column = group.next_column().unwrap().unwrap();
        let outlines: Vec<ByteArray> = rows.iter().map(|_| vec![7_u8; 3000].into()).collect();
        column.typed::<ByteArrayType>().write_batch(&outlines, Some(&present), None).unwrap();
        column.close().unwrap();
        group.close().unwrap();
    }
    writer.close().unwrap();
    out
}

/// Each file's version and bytes, by name.
type Objects = BTreeMap<String, (String, Arc<Vec<u8>>)>;

/// Objects by name, each with its version.
#[derive(Clone, Default)]
pub struct Bucket(pub Arc<Mutex<Objects>>);

impl Bucket {
    pub fn put(&self, object: &str, version: &str, bytes: Vec<u8>) {
        self.0.lock().unwrap().insert(object.to_owned(), (format!("\"{version}\""), Arc::new(bytes)));
    }

    /// Every place's file for every year, and the index over them, a row group per place.
    pub fn of(places: &[Place], years: &[i64], world: World) -> Self {
        let bucket = Self::default();
        let mut groups = Vec::new();
        for p in places {
            for y in years {
                bucket.put(&p.object(*y), "1", tiff(p, *y, world));
            }
            groups.push(years.iter().map(|y| (*p, *y)).collect());
        }
        bucket.put(INDEX, "1", index(&groups));
        bucket
    }

    /// The object and the range of a request.
    pub fn asked(request: &SeenRequest) -> (String, String) {
        let object = request.target.strip_prefix(ENDPOINT).unwrap().trim_start_matches('/');
        (object.to_owned(), request.header("range").unwrap_or_default().to_owned())
    }

    pub fn answer(&self, request: &SeenRequest) -> Reply {
        let (object, range) = Self::asked(request);
        let objects = self.0.lock().unwrap();
        let Some((etag, bytes)) = objects.get(&object) else { return Reply::status(404) };
        if request.header("if-match").is_some_and(|wanted| wanted != etag) {
            return Reply::status(412);
        }
        let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        let (start, end) = if from.is_empty() {
            (bytes.len().saturating_sub(to.parse().unwrap()), bytes.len())
        } else {
            (from.parse().unwrap(), bytes.len().min(to.parse::<usize>().unwrap() + 1))
        };
        Reply::status(206)
            .header("etag", etag)
            .header("x-goog-generation", "1760188903276635")
            .header("x-goog-hash", "crc32c=vcWKuQ==")
            .header("x-goog-hash", "md5=3/J28Eg9La+DSCbawIux4g==")
            .header("content-range", &format!("bytes {start}-{}/{}", end - 1, bytes.len()))
            .body(bytes[start..end].to_vec())
    }
}
