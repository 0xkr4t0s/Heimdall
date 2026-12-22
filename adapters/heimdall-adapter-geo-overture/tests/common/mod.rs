//! A small stand-in for the bucket: Parquet files laid out as the real ones are (nested columns, zstd,
//! boxes with statistics, the GeoParquet note with the file's bounds), a file list as S3 gives it, and
//! a server that answers range requests as S3 does.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use heimdall_adapter_sdk::testing::{Reply, SeenRequest};
use parquet::basic::{Compression, Type as Physical, ZstdLevel};
use parquet::data_type::{ByteArray, ByteArrayType, DoubleType};
use parquet::file::metadata::KeyValue;
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use parquet::schema::parser::parse_message_type;

pub const ENDPOINT: &str = "http://maps.example.com";
pub const RELEASE: &str = "2026-12-16.0";

pub type Point = [f64; 2];

/// A row of any of the tables.
#[derive(Debug, Clone, Default)]
pub struct Row {
    wkb: Vec<u8>,
    rect: [f64; 4],
    texts: BTreeMap<&'static str, String>,
    tags: Vec<(String, Option<String>)>,
    categories: Vec<&'static str>,
    /// `road_flags` or `rail_flags`, as the subtype says.
    flags: Vec<(Vec<&'static str>, Option<[f64; 2]>)>,
    sources: Vec<(&'static str, String, Option<[f64; 2]>)>,
}

fn wkb(kind: u32, parts: &[&[Point]]) -> Vec<u8> {
    let mut out = vec![1];
    out.extend(kind.to_le_bytes());
    if kind == 3 {
        out.extend(u32::try_from(parts.len()).unwrap().to_le_bytes());
    }
    for part in parts {
        if kind != 1 {
            out.extend(u32::try_from(part.len()).unwrap().to_le_bytes());
        }
        out.extend(part.iter().flatten().flat_map(|v| v.to_le_bytes()));
    }
    out
}

impl Row {
    fn new(kind: u32, points: &[Point]) -> Self {
        let edge = |i: usize, f: fn(f64, f64) -> f64| points.iter().map(|p| p[i]).reduce(f).unwrap();
        let rect = [edge(0, f64::min), edge(1, f64::min), edge(0, f64::max), edge(1, f64::max)];
        Self { wkb: wkb(kind, &[points]), rect, ..Self::default() }
    }

    pub fn point(at: Point) -> Self {
        Self::new(1, &[at])
    }

    pub fn line(points: &[Point]) -> Self {
        Self::new(2, points)
    }

    pub fn area(west: f64, south: f64, east: f64, north: f64) -> Self {
        Self::new(3, &[[west, south], [east, south], [east, north], [west, north], [west, south]])
    }

    pub fn text(mut self, column: &'static str, value: &str) -> Self {
        self.texts.insert(column, value.to_owned());
        self
    }

    pub fn tag(mut self, key: &str, value: &str) -> Self {
        self.tags.push((key.to_owned(), Some(value.to_owned())));
        self
    }

    pub fn way(self, subtype: &str, class: &str) -> Self {
        self.text("subtype", subtype).text("class", class)
    }

    pub fn flag(mut self, values: &[&'static str], between: Option<[f64; 2]>) -> Self {
        self.flags.push((values.to_vec(), between));
        self
    }

    pub fn osm(mut self, record: &str, between: Option<[f64; 2]>) -> Self {
        self.sources.push(("OpenStreetMap", record.to_owned(), between));
        self
    }

    pub fn from(mut self, dataset: &'static str, record: &str) -> Self {
        self.sources.push((dataset, record.to_owned(), None));
        self
    }

    pub fn category(mut self, basic: &str, all: &[&'static str]) -> Self {
        self.categories = all.to_vec();
        self.text("basic_category", basic)
    }
}

const SCHEMA: &str = "message schema {
    OPTIONAL BYTE_ARRAY geometry;
    OPTIONAL BYTE_ARRAY country (UTF8);
    OPTIONAL GROUP bbox { OPTIONAL DOUBLE xmin; OPTIONAL DOUBLE xmax; OPTIONAL DOUBLE ymin; OPTIONAL DOUBLE ymax; }
    OPTIONAL BYTE_ARRAY subtype (UTF8);
    OPTIONAL BYTE_ARRAY class (UTF8);
    OPTIONAL BYTE_ARRAY subclass (UTF8);
    OPTIONAL BYTE_ARRAY basic_category (UTF8);
    OPTIONAL GROUP taxonomy { OPTIONAL BYTE_ARRAY primary (UTF8);
        OPTIONAL GROUP hierarchy (LIST) { REPEATED GROUP list { OPTIONAL BYTE_ARRAY element (UTF8); } } }
    OPTIONAL GROUP names { OPTIONAL BYTE_ARRAY primary (UTF8); }
    OPTIONAL GROUP source_tags (MAP) { REPEATED GROUP key_value {
        REQUIRED BYTE_ARRAY key (UTF8); OPTIONAL BYTE_ARRAY value (UTF8); } }
    OPTIONAL GROUP sources (LIST) { REPEATED GROUP list { OPTIONAL GROUP element {
        OPTIONAL BYTE_ARRAY dataset (UTF8); OPTIONAL BYTE_ARRAY record_id (UTF8);
        OPTIONAL GROUP between (LIST) { REPEATED GROUP list { OPTIONAL DOUBLE element; } } } } }
    OPTIONAL GROUP road_flags (LIST) { REPEATED GROUP list { OPTIONAL GROUP element {
        OPTIONAL GROUP values (LIST) { REPEATED GROUP list { OPTIONAL BYTE_ARRAY element (UTF8); } }
        OPTIONAL GROUP between (LIST) { REPEATED GROUP list { OPTIONAL DOUBLE element; } } } } }
    OPTIONAL GROUP rail_flags (LIST) { REPEATED GROUP list { OPTIONAL GROUP element {
        OPTIONAL GROUP values (LIST) { REPEATED GROUP list { OPTIONAL BYTE_ARRAY element (UTF8); } }
        OPTIONAL GROUP between (LIST) { REPEATED GROUP list { OPTIONAL DOUBLE element; } } } } }
}";

/// A column as it is written: how deep each entry is defined, where it repeats, and the values.
#[derive(Default)]
struct Leaf {
    def: Vec<i16>,
    rep: Vec<i16>,
    texts: Vec<ByteArray>,
    numbers: Vec<f64>,
}

impl Leaf {
    fn entry(&mut self, def: i16, rep: i16) {
        self.def.push(def);
        self.rep.push(rep);
    }

    /// One row of a list inside a list; an entry without the inner list is None.
    fn nested<T>(&mut self, rows: &[Option<Vec<T>>], add: impl Fn(&mut Self, &T)) {
        if rows.is_empty() {
            self.entry(0, 0);
        }
        for (i, inner) in rows.iter().enumerate() {
            let rep = i16::from(i > 0);
            match inner {
                None => self.entry(3, rep),
                Some(values) => {
                    for (k, v) in values.iter().enumerate() {
                        self.entry(6, if k > 0 { 2 } else { rep });
                        add(self, v);
                    }
                }
            }
        }
    }
}

fn leaf(path: &str, rows: &[Row]) -> Leaf {
    let mut out = Leaf::default();
    for row in rows {
        let depth = if path.contains('.') { 2 } else { 1 };
        let mut text = |v: Option<&String>| {
            out.entry(if v.is_some() { depth } else { 0 }, 0);
            out.texts.extend(v.map(|v| ByteArray::from(v.as_str())));
        };
        let between = |b: &Option<[f64; 2]>| b.map(|b| b.to_vec());
        let number = |leaf: &mut Leaf, v: &f64| leaf.numbers.push(*v);
        match path {
            "geometry" => {
                out.entry(1, 0);
                out.texts.push(row.wkb.clone().into());
            }
            "bbox.xmin" | "bbox.ymin" | "bbox.xmax" | "bbox.ymax" => {
                let i = ["bbox.xmin", "bbox.ymin", "bbox.xmax", "bbox.ymax"].iter().position(|n| *n == path);
                out.entry(2, 0);
                out.numbers.push(row.rect[i.unwrap()]);
            }
            "names.primary" => text(row.texts.get("name")),
            "taxonomy.primary" => text(None),
            "taxonomy.hierarchy.list.element" => {
                if row.categories.is_empty() {
                    out.entry(0, 0);
                }
                for (i, c) in row.categories.iter().enumerate() {
                    out.entry(4, i16::from(i > 0));
                    out.texts.push((*c).into());
                }
            }
            "source_tags.key_value.key" | "source_tags.key_value.value" => {
                if row.tags.is_empty() {
                    out.entry(0, 0);
                }
                for (i, (key, value)) in row.tags.iter().enumerate() {
                    let (def, v) = if path.ends_with("key") { (2, Some(key)) } else { (3, value.as_ref()) };
                    out.entry(if v.is_some() { def } else { 2 }, i16::from(i > 0));
                    out.texts.extend(v.map(|v| ByteArray::from(v.as_str())));
                }
            }
            "sources.list.element.dataset" | "sources.list.element.record_id" => {
                if row.sources.is_empty() {
                    out.entry(0, 0);
                }
                for (i, (dataset, record, _)) in row.sources.iter().enumerate() {
                    out.entry(4, i16::from(i > 0));
                    out.texts.push(if path.ends_with("dataset") {
                        (*dataset).into()
                    } else {
                        record.as_str().into()
                    });
                }
            }
            "sources.list.element.between.list.element" => {
                out.nested(&row.sources.iter().map(|s| between(&s.2)).collect::<Vec<_>>(), number);
            }
            _ if path.contains("_flags.") => {
                let ours = row.texts.get("subtype").is_some_and(|s| path.starts_with(s.as_str()));
                let flags = if ours { row.flags.as_slice() } else { &[] };
                if path.contains(".values.") {
                    let values: Vec<_> = flags.iter().map(|f| Some(f.0.clone())).collect();
                    out.nested(&values, |leaf, v| leaf.texts.push((*v).into()));
                } else {
                    out.nested(&flags.iter().map(|f| between(&f.1)).collect::<Vec<_>>(), number);
                }
            }
            _ => text(row.texts.get(path)),
        }
    }
    out
}

/// A table's file, one row group per list of rows.
pub fn parquet(groups: &[Vec<Row>]) -> Vec<u8> {
    let schema = Arc::new(parse_message_type(SCHEMA).unwrap());
    let edge =
        |i: usize, f: fn(f64, f64) -> f64| groups.iter().flatten().map(|r| r.rect[i]).reduce(f).unwrap();
    let bounds = [edge(0, f64::min), edge(1, f64::min), edge(2, f64::max), edge(3, f64::max)];
    let note = serde_json::json!({"version": "1.1.0", "columns": {"geometry": {"encoding": "WKB",
        "bbox": bounds, "covering": {"bbox": {"xmin": ["bbox", "xmin"], "ymax": ["bbox", "ymax"]}}}}});
    let properties = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::default()))
        .set_key_value_metadata(Some(vec![KeyValue::new("geo".to_owned(), note.to_string())]))
        .build();
    let mut out = Vec::new();
    let mut writer = SerializedFileWriter::new(&mut out, schema, Arc::new(properties)).unwrap();
    let columns: Vec<(String, Physical)> =
        writer.schema_descr().columns().iter().map(|c| (c.path().string(), c.physical_type())).collect();
    for rows in groups {
        let mut group = writer.next_row_group().unwrap();
        for (path, kind) in &columns {
            let leaf = leaf(path, rows);
            let mut column = group.next_column().unwrap().unwrap();
            let (def, rep) = (Some(leaf.def.as_slice()), Some(leaf.rep.as_slice()));
            if *kind == Physical::DOUBLE {
                column.typed::<DoubleType>().write_batch(&leaf.numbers, def, rep).unwrap();
            } else {
                column.typed::<ByteArrayType>().write_batch(&leaf.texts, def, rep).unwrap();
            }
            column.close().unwrap();
        }
        group.close().unwrap();
    }
    writer.close().unwrap();
    out
}

/// Each file's version and bytes, by name.
type Objects = BTreeMap<String, (String, Arc<Vec<u8>>)>;

#[derive(Clone, Default)]
pub struct Bucket(Arc<Mutex<Objects>>);

/// What a request is for: a list, or some bytes of a file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Asked {
    List(String),
    Part(String, String),
}

impl Bucket {
    pub fn put(&self, key: &str, version: &str, bytes: Vec<u8>) {
        self.0.lock().unwrap().insert(key.to_owned(), (format!("\"{version}\""), Arc::new(bytes)));
    }

    /// Adds a file to one of the release's tables.
    pub fn table(&self, table: &str, name: &str, groups: &[Vec<Row>]) {
        self.put(&format!("release/{RELEASE}/{table}/{name}.zstd.parquet"), "1", parquet(groups));
    }

    pub fn asked(request: &SeenRequest) -> Asked {
        let target = request.target.strip_prefix(ENDPOINT).unwrap();
        match target.strip_prefix("/?") {
            Some(query) => {
                let prefix = query.split('&').find_map(|p| p.strip_prefix("prefix=")).unwrap();
                Asked::List(prefix.replace("%2F", "/").replace("%3D", "="))
            }
            None => {
                let range = request.header("range").unwrap_or_default();
                Asked::Part(target.trim_start_matches('/').to_owned(), range.to_owned())
            }
        }
    }

    fn list(&self, prefix: &str) -> Reply {
        let objects = self.0.lock().unwrap();
        let (mut files, mut folders) = (String::new(), BTreeSet::new());
        for (key, (etag, bytes)) in objects.iter() {
            let Some(rest) = key.strip_prefix(prefix) else { continue };
            if let Some((folder, _)) = rest.split_once('/') {
                folders
                    .insert(format!("<CommonPrefixes><Prefix>{prefix}{folder}/</Prefix></CommonPrefixes>"));
            } else {
                files += &format!(
                    "<Contents><Key>{key}</Key><LastModified>2026-12-16T21:46:03.000Z</LastModified>\
                     <ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",
                    etag.replace('"', "&quot;"),
                    bytes.len()
                );
            }
        }
        let folders: String = folders.into_iter().collect();
        Reply::ok(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult><Name>maps</Name>\
             <Prefix>{prefix}</Prefix><IsTruncated>false</IsTruncated>{files}{folders}</ListBucketResult>"
        ))
    }

    pub fn answer(&self, request: &SeenRequest) -> Reply {
        let (key, range) = match Self::asked(request) {
            Asked::List(prefix) => return self.list(&prefix),
            Asked::Part(key, range) => (key, range),
        };
        let objects = self.0.lock().unwrap();
        let Some((etag, bytes)) = objects.get(&key) else { return Reply::status(404) };
        if request.header("if-match") != Some(etag.as_str()) {
            return Reply::status(412);
        }
        let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        let (start, end) = (from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap() + 1);
        assert!(start < end && end <= bytes.len(), "asked for {range} of {}", bytes.len());
        Reply::status(206).header("etag", etag).body(bytes[start..end].to_vec())
    }
}
