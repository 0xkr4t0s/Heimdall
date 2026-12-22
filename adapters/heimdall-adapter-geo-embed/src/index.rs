//! Which file covers which place: the source's own index, a Parquet table with one row per file.
//!
//! The file names are random, so they can't be worked out from a position. The table is about 70 MB,
//! nearly all of it outlines; the columns needed here are a hundredth of a megabyte per thousand
//! files, stored apart from the rest, and the rows are sorted by place. So a run reads the table's
//! footer, picks the row groups whose bounds touch the area, and fetches only those columns.

use std::collections::BTreeSet;
use std::io::Read;
use std::ops::Range;
use std::sync::Arc;

use bytes::{Buf, Bytes};
use heimdall_adapter_sdk::AdapterError;
use parquet::column::reader::{get_column_reader, get_typed_column_reader};
use parquet::data_type::{ByteArrayType, DataType, DoubleType, Int64Type};
use parquet::file::metadata::{ParquetMetaData, ParquetMetaDataReader, RowGroupMetaData};
use parquet::file::reader::{ChunkReader, Length};
use parquet::file::serialized_reader::SerializedPageReader;
use parquet::file::statistics::Statistics;

use crate::utm::Utm;

/// West, south, east, north in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
}

impl Bounds {
    pub fn touches(&self, other: &Self) -> bool {
        self.west <= other.east
            && other.west <= self.east
            && self.south <= other.north
            && other.south <= self.north
    }

    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        (self.west..=self.east).contains(&lon) && (self.south..=self.north).contains(&lat)
    }
}

/// One file of the dataset.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// The object's name in the bucket.
    pub object: String,
    pub year: i64,
    pub utm: Utm,
    /// The pixel array's bounds, metres.
    pub west: f64,
    pub south: f64,
    pub east: f64,
    pub north: f64,
    /// Its bounds on the globe, clipped to the zone.
    pub bounds: Bounds,
}

const DEGREES: [&str; 4] = ["wgs84_west", "wgs84_south", "wgs84_east", "wgs84_north"];
const METRES: [&str; 4] = ["utm_west", "utm_south", "utm_east", "utm_north"];
/// A footer bigger than this isn't one of ours.
const MAX_FOOTER: usize = 8 << 20;

fn bad(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(format!("satellite embedding index: {what}"))
}

/// The table's footer, read from the file's last bytes: `Ok(Err(n))` when it is `n` bytes long and
/// `tail` holds fewer.
pub fn footer(tail: &[u8]) -> Result<Result<ParquetMetaData, usize>, AdapterError> {
    let end: &[u8; 8] = tail.last_chunk().ok_or_else(|| bad("too short"))?;
    if &end[4..] != b"PAR1" {
        return Err(bad("not a Parquet file"));
    }
    let length = u32::from_le_bytes([end[0], end[1], end[2], end[3]]) as usize;
    if length > MAX_FOOTER {
        return Err(bad("its footer is too long"));
    }
    let Some(start) = tail.len().checked_sub(length + 8) else {
        return Ok(Err(length + 8));
    };
    ParquetMetaDataReader::decode_metadata(&tail[start..tail.len() - 8]).map(Ok).map_err(bad)
}

fn column(group: &RowGroupMetaData, name: &str) -> Result<usize, AdapterError> {
    group
        .columns()
        .iter()
        .position(|c| c.column_path().string() == name)
        .ok_or_else(|| bad(format!("no column {name}")))
}

/// Smallest and largest value of a column of degrees, where the table records them.
fn extent(group: &RowGroupMetaData, name: &str) -> Result<Option<(f64, f64)>, AdapterError> {
    Ok(match group.column(column(group, name)?).statistics() {
        Some(Statistics::Double(s)) => s.min_opt().copied().zip(s.max_opt().copied()),
        _ => None,
    })
}

/// The row groups that may hold a file touching one of `areas`.
pub fn groups(meta: &ParquetMetaData, areas: &[Bounds]) -> Result<Vec<usize>, AdapterError> {
    let mut out = Vec::new();
    for (i, group) in meta.row_groups().iter().enumerate() {
        let [west, south, east, north] = DEGREES.map(|name| extent(group, name));
        let whole = match (west?, south?, east?, north?) {
            (Some(w), Some(s), Some(e), Some(n)) => {
                Some(Bounds { west: w.0, south: s.0, east: e.1, north: n.1 })
            }
            _ => None,
        };
        if whole.is_none_or(|b| areas.iter().any(|a| a.touches(&b))) {
            out.push(i);
        }
    }
    Ok(out)
}

/// Where the needed columns of a row group lie in the file, in [`read`]'s order.
pub fn ranges(meta: &ParquetMetaData, group: usize) -> Result<Vec<Range<u64>>, AdapterError> {
    let group = meta.row_group(group);
    ["year", "crs", "path"]
        .into_iter()
        .chain(METRES)
        .chain(DEGREES)
        .map(|name| {
            let (start, length) = group.column(column(group, name)?).byte_range();
            Ok(start..start + length)
        })
        .collect()
}

/// A column's bytes, addressed by their place in the file.
struct Section {
    start: u64,
    bytes: Bytes,
}

impl Section {
    fn at(&self, start: u64) -> parquet::errors::Result<Bytes> {
        let from = start.checked_sub(self.start).and_then(|n| usize::try_from(n).ok());
        from.filter(|n| *n <= self.bytes.len()).map(|n| self.bytes.slice(n..)).ok_or_else(|| {
            parquet::errors::ParquetError::EOF("read outside the column that was fetched".to_owned())
        })
    }
}

impl Length for Section {
    fn len(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

impl ChunkReader for Section {
    type T = bytes::buf::Reader<Bytes>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        Ok(self.at(start)?.reader())
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        let mut out = vec![0; length];
        self.get_read(start)?.read_exact(&mut out)?;
        Ok(out.into())
    }
}

/// Every value of a column; one that is missing is an error, since each row is a file.
fn values<T: DataType>(
    group: &RowGroupMetaData,
    name: &str,
    range: &Range<u64>,
    bytes: Bytes,
) -> Result<Vec<T::T>, AdapterError> {
    let index = column(group, name)?;
    let chunk = group.column(index);
    if chunk.column_type() != T::get_physical_type() {
        return Err(bad(format!("column {name} has another type")));
    }
    let rows = usize::try_from(group.num_rows()).map_err(bad)?;
    let section = Arc::new(Section { start: range.start, bytes });
    let pages = SerializedPageReader::new(section, chunk, rows, None).map_err(bad)?;
    let descriptor = chunk.column_descr_ptr();
    let reader = get_column_reader(descriptor, Box::new(pages));
    let mut reader = get_typed_column_reader::<T>(reader);
    let (mut out, mut present) = (Vec::with_capacity(rows), Vec::with_capacity(rows));
    let (read, ..) = reader.read_records(rows, Some(&mut present), None, &mut out).map_err(bad)?;
    if read != rows || out.len() != rows {
        return Err(bad(format!("column {name} has gaps")));
    }
    Ok(out)
}

/// The object a `gs://bucket/name` path names, if the name is one that is safe to put in a URL.
fn object(path: &str) -> Option<&str> {
    let (_, name) = path.strip_prefix("gs://")?.split_once('/')?;
    let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b));
    (plain && !name.contains("..")).then_some(name)
}

/// What the index says about some places.
#[derive(Debug, Default)]
pub struct Found {
    pub scenes: Vec<Scene>,
    /// Every year with data in the row groups read.
    pub years: BTreeSet<i64>,
}

/// Adds a row group's files of one of `years` that touch one of `areas`. `columns` are the bytes of
/// [`ranges`].
pub fn read(
    meta: &ParquetMetaData,
    group: usize,
    columns: Vec<Bytes>,
    years: &[i64],
    areas: &[Bounds],
    found: &mut Found,
) -> Result<(), AdapterError> {
    let ranges = ranges(meta, group)?;
    let group = meta.row_group(group);
    if columns.len() != ranges.len() {
        return Err(bad("columns missing"));
    }
    let mut parts = ranges.iter().zip(columns);
    let mut next = || parts.next().ok_or_else(|| bad("columns missing"));
    let (range, bytes) = next()?;
    let year = values::<Int64Type>(group, "year", range, bytes)?;
    let (range, bytes) = next()?;
    let crs = values::<ByteArrayType>(group, "crs", range, bytes)?;
    let (range, bytes) = next()?;
    let path = values::<ByteArrayType>(group, "path", range, bytes)?;
    let mut numbers = Vec::new();
    for name in METRES.into_iter().chain(DEGREES) {
        let (range, bytes) = next()?;
        numbers.push(values::<DoubleType>(group, name, range, bytes)?);
    }
    for i in 0..year.len() {
        found.years.insert(year[i]);
        let n = |k: usize| numbers[k][i];
        let bounds = Bounds { west: n(4), south: n(5), east: n(6), north: n(7) };
        if !years.contains(&year[i]) || !areas.iter().any(|a| a.touches(&bounds)) {
            continue;
        }
        let text = |b: &parquet::data_type::ByteArray| b.as_utf8().map(str::to_owned).map_err(bad);
        let (crs, path) = (text(&crs[i])?, text(&path[i])?);
        found.scenes.push(Scene {
            object: object(&path).ok_or_else(|| bad("a file has an unexpected name"))?.to_owned(),
            year: year[i],
            utm: Utm::from_epsg(&crs).ok_or_else(|| bad(format!("a file is in {crs}, not UTM")))?,
            west: n(0),
            south: n(1),
            east: n(2),
            north: n(3),
            bounds,
        });
    }
    Ok(())
}
