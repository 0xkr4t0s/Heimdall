//! Reading a few columns of a few row groups out of Parquet files, without the rest of the file.
//!
//! A file's footer says where each column of each group of rows (some 20,000) lies, and between which
//! coordinates its rows are; the rows are sorted by place. So a search reads the end of each file for
//! its bounds, the footers of those that touch the area, and then single columns.

use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;
use std::sync::Arc;

use bytes::{Buf, Bytes};
use futures::{StreamExt, TryStreamExt};
use heimdall_adapter_sdk::AdapterError;
use parquet::basic::Type as Physical;
use parquet::column::reader::{get_column_reader, get_typed_column_reader};
use parquet::data_type::{ByteArray, ByteArrayType, DataType, DoubleType, FloatType};
use parquet::file::metadata::{ParquetMetaData, ParquetMetaDataReader, RowGroupMetaData};
use parquet::file::reader::{ChunkReader, Length};
use parquet::file::serialized_reader::SerializedPageReader;
use parquet::file::statistics::Statistics;
use parquet::schema::types::Type;

use crate::source::{Object, Source, blocking};
use crate::tree::Rect;

/// Requests in flight at once.
pub const PARALLEL: usize = 16;
/// The file's bounds stand in the last few kilobytes, behind the list of row groups.
const TAIL: u64 = 16 << 10;
/// A footer bigger than this isn't one of ours.
const MAX_FOOTER: u64 = 32 << 20;
/// Two columns this near to each other are fetched in one request.
const GAP: u64 = 64 << 10;
/// Bounds are kept as 32-bit floats, which are off by up to a metre and a half.
const ROUNDING: f64 = 2e-5;

const WEST: &str = "bbox.xmin";
const SOUTH: &str = "bbox.ymin";
const EAST: &str = "bbox.xmax";
const NORTH: &str = "bbox.ymax";
/// The columns of [`Columns::rects`].
pub const BOUNDS: [&str; 4] = [WEST, SOUTH, EAST, NORTH];

fn bad(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(format!("Overture map files: {what}"))
}

/// One file with its footer.
#[derive(Debug)]
pub struct File {
    pub object: Object,
    pub meta: ParquetMetaData,
}

/// A file's bounds from its last bytes (`"bbox": [w, s, e, n]` in its GeoParquet note, which also names
/// the columns with each row's box under that word). None when they aren't there; such a file is read
/// like one that touches the area.
fn file_bounds(tail: &[u8]) -> Option<Rect> {
    let mark = b"\"bbox\"";
    let starts = (0..tail.len()).filter(|i| tail[*i..].starts_with(mark));
    starts.filter_map(|i| numbers_after(&tail[i + mark.len()..])).next_back()
}

/// The four numbers of `: [w, s, e, n]`.
fn numbers_after(rest: &[u8]) -> Option<Rect> {
    let rest = rest.trim_ascii_start().strip_prefix(b":")?.trim_ascii_start();
    let close = rest.iter().position(|b| *b == b']').filter(|_| rest.starts_with(b"["))?;
    let numbers: Vec<f64> = serde_json::from_slice(&rest[..=close]).ok()?;
    let [west, south, east, north] = numbers[..] else { return None };
    Some(Rect { west, south, east, north })
}

/// The files that touch the area, each with its footer.
pub async fn open(
    source: &Source<'_>,
    objects: Vec<Object>,
    touches: impl Fn(&Rect) -> bool,
) -> Result<Vec<Arc<File>>, AdapterError> {
    let mut tails: Vec<(Object, Bytes)> =
        futures::stream::iter(objects.into_iter().map(|object| async move {
            let tail = source.part(&object, object.size.saturating_sub(TAIL)..object.size).await?;
            Ok::<_, AdapterError>((object, tail))
        }))
        .buffer_unordered(PARALLEL)
        .try_collect()
        .await?;
    tails.retain(|(_, tail)| file_bounds(tail).is_none_or(|b| touches(&b)));
    let mut files: Vec<Arc<File>> =
        futures::stream::iter(tails.into_iter().map(|(object, tail)| async move {
            let end: &[u8; 8] = tail.last_chunk().ok_or_else(|| bad("a file is too short"))?;
            if &end[4..] != b"PAR1" {
                return Err(bad("not a Parquet file"));
            }
            let length = u64::from(u32::from_le_bytes([end[0], end[1], end[2], end[3]]));
            let start = object.size.checked_sub(length + 8).filter(|_| length <= MAX_FOOTER);
            let start = start.ok_or_else(|| bad("a footer is too long"))?;
            let footer = source.part(&object, start..object.size - 8).await?;
            let meta = blocking(move || ParquetMetaDataReader::decode_metadata(&footer).map_err(bad)).await?;
            Ok(Arc::new(File { object, meta }))
        }))
        .buffer_unordered(PARALLEL)
        .try_collect()
        .await?;
    files.sort_by(|a, b| a.object.key.cmp(&b.object.key));
    Ok(files)
}

fn column(group: &RowGroupMetaData, name: &str) -> Result<usize, AdapterError> {
    group
        .columns()
        .iter()
        .position(|c| c.column_path().string() == name)
        .ok_or_else(|| bad(format!("no column {name}")))
}

/// Where a column of a row group lies in its file.
pub fn place(group: &RowGroupMetaData, name: &str) -> Result<Range<u64>, AdapterError> {
    let (start, length) = group.column(column(group, name)?).byte_range();
    Ok(start..start.checked_add(length).ok_or_else(|| bad("a column out of bounds"))?)
}

/// Smallest and largest value of a column of numbers, where the file records them.
fn extent(group: &RowGroupMetaData, name: &str) -> Result<Option<(f64, f64)>, AdapterError> {
    Ok(match group.column(column(group, name)?).statistics() {
        Some(Statistics::Double(s)) => s.min_opt().copied().zip(s.max_opt().copied()),
        Some(Statistics::Float(s)) => {
            s.min_opt().map(|v| f64::from(*v)).zip(s.max_opt().map(|v| f64::from(*v)))
        }
        _ => None,
    })
}

fn rounded(r: Rect) -> Rect {
    Rect {
        west: r.west - ROUNDING,
        south: r.south - ROUNDING,
        east: r.east + ROUNDING,
        north: r.north + ROUNDING,
    }
}

/// The box around a row group's features; the whole globe when the file doesn't say.
pub fn group_bounds(group: &RowGroupMetaData) -> Result<Rect, AdapterError> {
    let (w, s) = (extent(group, WEST)?, extent(group, SOUTH)?);
    let (e, n) = (extent(group, EAST)?, extent(group, NORTH)?);
    Ok(match (w, s, e, n) {
        (Some(w), Some(s), Some(e), Some(n)) => {
            rounded(Rect { west: w.0, south: s.0, east: e.1, north: n.1 })
        }
        _ => Rect { west: -180.0, south: -90.0, east: 180.0, north: 90.0 },
    })
}

/// Whether a row group may hold `value` in a column of texts.
pub fn may_hold(group: &RowGroupMetaData, name: &str, value: &str) -> Result<bool, AdapterError> {
    Ok(match group.column(column(group, name)?).statistics() {
        Some(Statistics::ByteArray(s)) => match (s.min_opt(), s.max_opt()) {
            (Some(min), Some(max)) => (min.data()..=max.data()).contains(&value.as_bytes()),
            _ => true,
        },
        _ => true,
    })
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

/// Some columns of one row group, fetched and not yet read.
pub struct Columns {
    file: Arc<File>,
    group: usize,
    parts: HashMap<String, (Range<u64>, Bytes)>,
}

/// Fetches columns of a row group, those that lie close together in one request.
pub async fn fetch(
    source: &Source<'_>,
    file: &Arc<File>,
    group: usize,
    names: &[&str],
) -> Result<Columns, AdapterError> {
    let mut parts = HashMap::new();
    for (whole, inner) in spans(file, group, names)? {
        let bytes = source.part(&file.object, whole.clone()).await?;
        for (name, range) in inner {
            let at = |n: u64| usize::try_from(n - whole.start).unwrap_or(usize::MAX);
            let bytes = bytes.slice(at(range.start)..at(range.end));
            parts.insert(name, (range, bytes));
        }
    }
    Ok(Columns { file: file.clone(), group, parts })
}

type Span = (Range<u64>, Vec<(String, Range<u64>)>);

/// The requests [`fetch`] makes, and the columns each brings.
fn spans(file: &File, group: usize, names: &[&str]) -> Result<Vec<Span>, AdapterError> {
    let group = file.meta.row_group(group);
    let mut ranges = Vec::new();
    for name in names {
        let range = place(group, name)?;
        if range.is_empty() || range.end > file.object.size {
            return Err(bad("a column out of bounds"));
        }
        ranges.push(((*name).to_owned(), range));
    }
    ranges.sort_by_key(|(_, r)| r.start);
    let mut out: Vec<Span> = Vec::new();
    for (name, range) in ranges {
        match out.last_mut() {
            Some((whole, inner)) if range.start <= whole.end + GAP => {
                whole.end = whole.end.max(range.end);
                inner.push((name, range));
            }
            _ => out.push((range.clone(), vec![(name, range)])),
        }
    }
    Ok(out)
}

/// The byte ranges [`fetch`] would ask for.
pub fn cost<'f>(
    file: &'f File,
    group: usize,
    names: &[&str],
) -> Result<Vec<(&'f Object, Range<u64>)>, AdapterError> {
    Ok(spans(file, group, names)?.into_iter().map(|(r, _)| (&file.object, r)).collect())
}

/// A column as the file stores it: the values there are, and for each entry how deep it is defined and
/// at which level it repeats.
struct Leaf<T> {
    values: Vec<T>,
    def: Vec<i16>,
    rep: Vec<i16>,
    /// An entry defined this deep has a value.
    full: i16,
    /// For each list around the value, outermost first, how deep an entry of that list is defined.
    lists: Vec<i16>,
}

/// How deep the entries of each list on the way to a column are defined.
fn list_depths(root: &Type, path: &[String]) -> Vec<i16> {
    use parquet::basic::Repetition;
    let (mut depth, mut out) = (0, Vec::new());
    let mut at = root;
    for part in path {
        let Some(next) = at.get_fields().iter().find(|f| f.name() == part) else { break };
        match next.get_basic_info().repetition() {
            Repetition::OPTIONAL => depth += 1,
            Repetition::REPEATED => {
                depth += 1;
                out.push(depth);
            }
            Repetition::REQUIRED => {}
        }
        at = next;
        if at.is_primitive() {
            break;
        }
    }
    out
}

impl Columns {
    fn meta(&self) -> &RowGroupMetaData {
        self.file.meta.row_group(self.group)
    }

    pub fn rows(&self) -> Result<usize, AdapterError> {
        usize::try_from(self.meta().num_rows()).map_err(bad)
    }

    fn leaf<T: DataType>(&self, name: &str) -> Result<Leaf<T::T>, AdapterError> {
        let (range, bytes) = self.parts.get(name).ok_or_else(|| bad(format!("column {name} wasn't read")))?;
        let chunk = self.meta().column(column(self.meta(), name)?);
        if chunk.column_type() != T::get_physical_type() {
            return Err(bad(format!("column {name} has another type")));
        }
        let rows = self.rows()?;
        let section = Arc::new(Section { start: range.start, bytes: bytes.clone() });
        let pages = SerializedPageReader::new(section, chunk, rows, None).map_err(bad)?;
        let descriptor = chunk.column_descr_ptr();
        let full = descriptor.max_def_level();
        let lists = list_depths(self.file.meta.file_metadata().schema(), chunk.column_path().parts());
        let mut reader = get_typed_column_reader::<T>(get_column_reader(descriptor, Box::new(pages)));
        let mut out = Leaf { values: Vec::new(), def: Vec::new(), rep: Vec::new(), full, lists };
        let mut done = 0;
        while done < rows {
            let (read, ..) = reader
                .read_records(rows - done, Some(&mut out.def), Some(&mut out.rep), &mut out.values)
                .map_err(bad)?;
            if read == 0 {
                return Err(bad(format!("column {name} is cut short")));
            }
            done += read;
        }
        Ok(out)
    }

    fn flat<T: DataType>(&self, name: &str) -> Result<Vec<Option<T::T>>, AdapterError> {
        let leaf = self.leaf::<T>(name)?;
        if leaf.full == 0 {
            return Ok(leaf.values.into_iter().map(Some).collect());
        }
        let mut values = leaf.values.into_iter();
        Ok(leaf.def.into_iter().map(|d| if d == leaf.full { values.next() } else { None }).collect())
    }

    /// A column of texts (or of raw bytes).
    pub fn texts(&self, name: &str) -> Result<Vec<Option<ByteArray>>, AdapterError> {
        self.flat::<ByteArrayType>(name)
    }

    fn numbers(&self, name: &str) -> Result<Vec<Option<f64>>, AdapterError> {
        let index = column(self.meta(), name)?;
        if self.meta().column(index).column_type() == Physical::FLOAT {
            return Ok(self.flat::<FloatType>(name)?.into_iter().map(|v| v.map(f64::from)).collect());
        }
        self.flat::<DoubleType>(name)
    }

    /// Each row's box ([`BOUNDS`]). A row without one could be anywhere.
    pub fn rects(&self) -> Result<Vec<Rect>, AdapterError> {
        let [west, south, east, north] = BOUNDS.map(|name| self.numbers(name));
        let (west, south, east, north) = (west?, south?, east?, north?);
        let one = |i: usize| {
            let (west, south, east, north) = (west[i]?, south[i]?, east[i]?, north[i]?);
            Some(rounded(Rect { west, south, east, north }))
        };
        let anywhere = Rect { west: -180.0, south: -90.0, east: 180.0, north: 90.0 };
        Ok((0..self.rows()?).map(|i| one(i).unwrap_or(anywhere)).collect())
    }

    /// A column of lists of texts; a missing entry is None, so that two columns of the same list agree
    /// in their places.
    pub fn text_lists(&self, name: &str) -> Result<Vec<Vec<Option<ByteArray>>>, AdapterError> {
        let leaf = self.leaf::<ByteArrayType>(name)?;
        let depth = *leaf.lists.first().ok_or_else(|| bad(format!("column {name} is no list")))?;
        let mut values = leaf.values.into_iter();
        let mut out: Vec<Vec<Option<ByteArray>>> = Vec::new();
        for (def, rep) in leaf.def.into_iter().zip(leaf.rep) {
            if rep == 0 {
                out.push(Vec::new());
            }
            let row = out.last_mut().ok_or_else(|| bad("a list without a row"))?;
            if def >= depth {
                row.push(if def == leaf.full { values.next() } else { None });
            }
        }
        Ok(out)
    }

    /// A column of lists of lists, such as the values of each entry of `road_flags`.
    fn nested<T: DataType>(&self, name: &str) -> Result<Vec<Vec<Vec<T::T>>>, AdapterError> {
        let leaf = self.leaf::<T>(name)?;
        let outer = *leaf.lists.first().ok_or_else(|| bad(format!("column {name} is no list")))?;
        let mut values = leaf.values.into_iter();
        let mut out: Vec<Vec<Vec<T::T>>> = Vec::new();
        for (def, rep) in leaf.def.into_iter().zip(leaf.rep) {
            if rep == 0 {
                out.push(Vec::new());
            }
            let row = out.last_mut().ok_or_else(|| bad("a list without a row"))?;
            if rep <= 1 && def >= outer {
                row.push(Vec::new());
            }
            if def == leaf.full
                && let (Some(entry), Some(value)) = (row.last_mut(), values.next())
            {
                entry.push(value);
            }
        }
        Ok(out)
    }

    pub fn nested_texts(&self, name: &str) -> Result<Vec<Vec<Vec<ByteArray>>>, AdapterError> {
        self.nested::<ByteArrayType>(name)
    }

    pub fn nested_numbers(&self, name: &str) -> Result<Vec<Vec<Vec<f64>>>, AdapterError> {
        self.nested::<DoubleType>(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo029_a_files_bounds_are_told_from_the_names_of_its_box_columns() {
        let note = br#"..{"columns": {"geometry": {"bbox": [-1.5, 2, 3e0, 4], "covering": {"bbox": {"xmin":
            ["bbox", "xmin"]}}}}}....PAR1"#;
        let bounds = Rect { west: -1.5, south: 2.0, east: 3.0, north: 4.0 };
        assert_eq!(file_bounds(note), Some(bounds));
        assert_eq!(file_bounds(&note[..40]), None);
        assert_eq!(file_bounds(br#""bbox": [1, 2, 3]"#), None);
        assert_eq!(file_bounds(b""), None);
    }
}
