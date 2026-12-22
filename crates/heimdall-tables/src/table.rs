//! A file as one table: what kind of file it is, its sheets, where its header is and what its columns
//! are called, and its rows one after the other. A file is read again for each pass, because a call list
//! of a million rows is one an import can turn into a few links.

use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};

use calamine::{
    Data, DataRef, ExcelDateTime, Reader, SheetType, SheetVisible, Xls, XlsError, Xlsx, XlsxError,
};
use serde::{Deserialize, Serialize};

use crate::error::{Result, TableError};
use crate::text::{self, Records, most_common};
use crate::value::looks_like_a_value;

/// Columns of one table. Beyond that it is the separator that is wrong.
pub const MAX_COLUMNS: usize = 1_000;
/// Characters of a column's name that count.
const MAX_NAME: usize = 200;
/// Rows looked at to find the header.
const SAMPLE_ROWS: usize = 50;
/// What the parts of a workbook may unpack to: its sheets, which are read a cell at a time, and the
/// others, which are held in memory.
const MAX_SHEET_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_OTHER_BYTES: u64 = 128 * 1024 * 1024;

/// How to read a file, where the operator says so; the rest is worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    /// The sheet of a workbook. Worked out: the first that is shown and holds something.
    #[serde(default)]
    pub sheet: Option<String>,
    /// The encoding of a text file, as the web names them (`windows-1251`).
    #[serde(default)]
    pub encoding: Option<String>,
    /// The character between the values of a text file.
    #[serde(default)]
    pub separator: Option<String>,
    /// The line or row that names the columns, from 1; 0 when none does.
    #[serde(default)]
    pub header_row: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    Xlsx,
    Xls,
}

/// What a workbook says a cell is. A text file only has text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// Written with a decimal point and nothing between the thousands.
    Number,
    /// Written as ISO 8601.
    Date,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub kind: Kind,
}

/// A row with something in it: the filled cells by column, from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line: u32,
    pub cells: Vec<(usize, Cell)>,
}

impl Row {
    pub fn get(&self, column: usize) -> Option<&Cell> {
        self.cells.binary_search_by_key(&column, |(at, _)| *at).ok().map(|n| &self.cells[n].1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sheet {
    pub name: String,
    pub hidden: bool,
}

/// Something to know about how the file was read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub line: Option<u32>,
    pub message: String,
}

enum Source {
    Text { text: String, separator: char },
    Xlsx(Box<Xlsx<Cursor<Vec<u8>>>>),
    Xls(Box<Xls<Cursor<Vec<u8>>>>),
}

/// An open file, one sheet of it chosen.
pub struct Table {
    source: Source,
    pub format: Format,
    pub sheets: Vec<Sheet>,
    /// How it is read, with nothing left open.
    pub reading: Reading,
    /// The columns' names by place; [`Table::name`] names those beyond.
    header: Vec<Option<String>>,
    pub notes: Vec<Note>,
}

impl Table {
    /// Opens a file's bytes. What `wanted` leaves open is worked out.
    pub fn open(bytes: Vec<u8>, wanted: &Reading) -> Result<Self> {
        // The spreadsheet library reads files anyone can have made. If one makes it panic, that file can't
        // be read; the process goes on.
        catch_unwind(AssertUnwindSafe(|| Self::open_checked(bytes, wanted)))
            .unwrap_or_else(|_| Err(unreadable("it is damaged")))
    }

    fn open_checked(bytes: Vec<u8>, wanted: &Reading) -> Result<Self> {
        let mut notes = Vec::new();
        let mut reading = Reading { header_row: wanted.header_row, ..Reading::default() };
        let (source, format, sheets) = if bytes.starts_with(b"PK\x03\x04") {
            check_parts(&bytes, MAX_SHEET_BYTES, MAX_OTHER_BYTES)?;
            let book = Xlsx::new(Cursor::new(bytes)).map_err(xlsx_error)?;
            let sheets = sheets_of(book.sheets_metadata());
            (Source::Xlsx(Box::new(book)), Format::Xlsx, sheets)
        } else if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
            // A workbook with a password is one of these with the real one encrypted inside.
            let package: Vec<u8> = "EncryptedPackage".encode_utf16().flat_map(u16::to_le_bytes).collect();
            if bytes.windows(package.len()).any(|part| part == package) {
                return Err(unreadable("it is protected with a password"));
            }
            let book = Xls::new(Cursor::new(bytes)).map_err(xls_error)?;
            let sheets = sheets_of(book.sheets_metadata());
            (Source::Xls(Box::new(book)), Format::Xls, sheets)
        } else {
            let read = text::decode(&bytes, wanted.encoding.as_deref())?;
            refuse_markup(&read.text)?;
            if read.unreadable > 0 {
                let message = format!("{} characters aren't {}", read.unreadable, read.encoding);
                notes.push(Note { line: None, message });
            }
            let separator = match wanted.separator.as_deref().map(|s| (s, s.chars().collect::<Vec<_>>())) {
                None => text::guess_separator(&read.text),
                Some((_, said)) if said.len() == 1 && text::is_separator(said[0]) => said[0],
                Some(_) => {
                    let message = "one character that is neither a letter, a digit nor a quote";
                    return Err(TableError::field(&["reading", "separator"], message));
                }
            };
            reading.encoding = Some(read.encoding.to_owned());
            reading.separator = Some(separator.to_string());
            (Source::Text { text: read.text, separator }, Format::Csv, Vec::new())
        };
        let mut table = Self { source, format, sheets, reading, header: Vec::new(), notes };
        table.choose_sheet(wanted.sheet.as_deref())?;
        table.find_header()?;
        Ok(table)
    }

    fn choose_sheet(&mut self, wanted: Option<&str>) -> Result<()> {
        if self.format == Format::Csv {
            return match wanted {
                Some(_) => Err(TableError::field(&["reading", "sheet"], "a text file has no sheets")),
                None => Ok(()),
            };
        }
        if let Some(name) = wanted {
            if !self.sheets.iter().any(|sheet| sheet.name == name) {
                let names: Vec<&str> = self.sheets.iter().map(|sheet| sheet.name.as_str()).collect();
                let message = format!("the workbook has no such sheet; it has {}", names.join(", "));
                return Err(TableError::field(&["reading", "sheet"], message));
            }
            self.reading.sheet = Some(name.to_owned());
            return Ok(());
        }
        let shown_first: Vec<String> = [false, true]
            .iter()
            .flat_map(|hidden| self.sheets.iter().filter(move |sheet| sheet.hidden == *hidden))
            .map(|sheet| sheet.name.clone())
            .collect();
        for name in shown_first {
            self.reading.sheet = Some(name);
            if !self.first_rows(1)?.is_empty() {
                return Ok(());
            }
        }
        Err(TableError::refused(422, "no sheet of this workbook holds anything"))
    }

    fn first_rows(&mut self, count: usize) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        self.each_from(0, &mut |row| {
            rows.push(row);
            Ok(rows.len() < count)
        })?;
        Ok(rows)
    }

    fn find_header(&mut self) -> Result<()> {
        let at = match self.reading.header_row {
            Some(at) => at,
            None => {
                let sample = self.first_rows(SAMPLE_ROWS)?;
                if sample.is_empty() {
                    return Err(TableError::refused(422, "the file is empty"));
                }
                header_of(&sample).unwrap_or(0)
            }
        };
        self.reading.header_row = Some(at);
        if at == 0 {
            return Ok(());
        }
        let mut found = None;
        self.each_from(at, &mut |row| {
            found = Some(row).filter(|row| row.line == at);
            Ok(false)
        })?;
        let Some(row) = found else {
            let message = format!("there is nothing on line {at} to name the columns by");
            return Err(TableError::field(&["reading", "header_row"], message));
        };
        let mut taken: Vec<String> = Vec::new();
        for (column, cell) in row.cells {
            let words: Vec<&str> = cell
                .text
                .split(|c: char| c.is_whitespace() || c.is_control())
                .filter(|w| !w.is_empty())
                .collect();
            let name: String = words.join(" ").chars().take(MAX_NAME).collect();
            if name.is_empty() {
                continue;
            }
            let same = |a: &String| a.to_lowercase() == name.to_lowercase();
            let mut free = name.clone();
            if taken.iter().any(same) {
                let numbered = (2..).map(|n| format!("{name} ({n})"));
                free = numbered.into_iter().find(|n| !taken.contains(n)).unwrap_or(name);
            }
            taken.push(free.clone());
            if self.header.len() <= column {
                self.header.resize(column + 1, None);
            }
            self.header[column] = Some(free);
        }
        Ok(())
    }

    /// What a column is called: its header, or `Column C` by its place.
    pub fn name(&self, column: usize) -> String {
        match self.header.get(column).cloned().flatten() {
            Some(name) => name,
            None => {
                let name = format!("Column {}", letters(column));
                let taken = self.header.iter().flatten().any(|header| *header == name);
                if taken { format!("{name} (no name)") } else { name }
            }
        }
    }

    /// The columns the header names, by place.
    pub fn named_columns(&self) -> impl Iterator<Item = usize> {
        self.header.iter().enumerate().filter(|(_, name)| name.is_some()).map(|(at, _)| at)
    }

    /// Hands every row below the header to `f`, in the order of the file, until it says `false`.
    pub fn each(&mut self, f: &mut dyn FnMut(Row) -> Result<bool>) -> Result<()> {
        let from = self.reading.header_row.unwrap_or(0) + 1;
        catch_unwind(AssertUnwindSafe(|| self.each_from(from, f)))
            .unwrap_or_else(|_| Err(unreadable("it is damaged")))
    }

    fn each_from(&mut self, from: u32, f: &mut dyn FnMut(Row) -> Result<bool>) -> Result<()> {
        let sheet = self.reading.sheet.clone().unwrap_or_default();
        let mut give = |line: u32, cells: Vec<(usize, Cell)>| -> Result<bool> {
            if line < from || cells.is_empty() {
                return Ok(true);
            }
            if cells.last().is_some_and(|(column, _)| *column >= MAX_COLUMNS) {
                return Err(too_wide(line));
            }
            f(Row { line, cells })
        };
        match &mut self.source {
            Source::Text { text, separator } => {
                for record in Records::new(text, *separator) {
                    let filled = record.fields.into_iter().enumerate().filter(|(_, f)| !f.trim().is_empty());
                    let cells = filled.map(|(at, text)| (at, Cell { text, kind: Kind::Text })).collect();
                    if !give(record.line, cells)? {
                        break;
                    }
                }
            }
            Source::Xlsx(book) => {
                let mut reader = book.worksheet_cells_reader(&sheet).map_err(xlsx_error)?;
                let (mut line, mut cells) = (0, Vec::new());
                while let Some(cell) = reader.next_cell().map_err(xlsx_error)? {
                    let (row, column) = cell.get_position();
                    if row + 1 != line {
                        if !give(line, in_order(std::mem::take(&mut cells)))? {
                            return Ok(());
                        }
                        line = row + 1;
                    }
                    cells.extend(cell_of(cell.get_value()).map(|cell| (column as usize, cell)));
                    if cells.len() > MAX_COLUMNS {
                        return Err(too_wide(line));
                    }
                }
                give(line, in_order(cells))?;
            }
            Source::Xls(book) => {
                let range = book.worksheet_range(&sheet).map_err(xls_error)?;
                let (top, left) = range.start().unwrap_or_default();
                for (line, row) in (top + 1..).zip(range.rows()) {
                    let filled = row
                        .iter()
                        .enumerate()
                        .filter_map(|(at, data)| Some((left as usize + at, cell_of(&as_ref(data))?)));
                    if !give(line, filled.collect())? {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// The first line whose quotes had to be guessed at, and how many there are.
    pub fn odd_quotes(&self) -> Option<(u32, usize)> {
        let Source::Text { text, separator } = &self.source else { return None };
        let mut odd = Records::new(text, *separator).filter(|record| record.odd_quotes).map(|r| r.line);
        let first = odd.next()?;
        Some((first, 1 + odd.count()))
    }
}

/// The cells of a row by column; the last of two for one column.
fn in_order(mut cells: Vec<(usize, Cell)>) -> Vec<(usize, Cell)> {
    if !cells.is_sorted_by(|a, b| a.0 < b.0) {
        cells.reverse();
        cells.sort_by_key(|(column, _)| *column);
        cells.dedup_by_key(|(column, _)| *column);
    }
    cells
}

/// `A`, `B`, … `Z`, `AA`, as spreadsheets name columns.
pub fn letters(column: usize) -> String {
    let mut n = column + 1;
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(char::from(b'A' + u8::try_from(n % 26).unwrap_or(0)));
        n /= 26;
    }
    out.iter().rev().collect()
}

/// The first row as wide as the table that holds only names; `None` when that row is data already.
fn header_of(rows: &[Row]) -> Option<u32> {
    let widths: Vec<usize> = rows.iter().map(|row| row.cells.len()).collect();
    let usual = most_common(&widths)?;
    // A title or a note above the table fills fewer cells.
    let first =
        rows.iter().find(|row| row.cells.len() * 10 >= usual * 6 && (usual == 1 || row.cells.len() > 1))?;
    let named =
        first.cells.iter().all(|(_, cell)| cell.kind == Kind::Text && !looks_like_a_value(&cell.text));
    // A single row can't be told from a list of one thing; it is taken for data only when it has values.
    named.then_some(first.line)
}

fn sheets_of(sheets: &[calamine::Sheet]) -> Vec<Sheet> {
    let tables = sheets.iter().filter(|sheet| sheet.typ == SheetType::WorkSheet);
    tables
        .map(|sheet| Sheet { name: sheet.name.clone(), hidden: sheet.visible != SheetVisible::Visible })
        .collect()
}

fn as_ref(data: &Data) -> DataRef<'_> {
    match data {
        Data::Int(n) => DataRef::Int(*n),
        Data::Float(n) => DataRef::Float(*n),
        Data::String(text) => DataRef::SharedString(text),
        Data::Bool(flag) => DataRef::Bool(*flag),
        Data::DateTime(at) => DataRef::DateTime(*at),
        Data::DateTimeIso(at) => DataRef::DateTimeIso(at.clone()),
        Data::DurationIso(at) => DataRef::DurationIso(at.clone()),
        Data::Error(_) | Data::Empty => DataRef::Empty,
        #[allow(unreachable_patterns)]
        _ => DataRef::Empty,
    }
}

/// A cell of a workbook as text. An error (`#N/A`) is no value.
fn cell_of(data: &DataRef<'_>) -> Option<Cell> {
    let (text, kind) = match data {
        DataRef::Int(n) => (n.to_string(), Kind::Number),
        DataRef::Float(n) => (number(*n)?, Kind::Number),
        DataRef::String(text) => (text.clone(), Kind::Text),
        DataRef::SharedString(text) => ((*text).to_owned(), Kind::Text),
        DataRef::Bool(flag) => (flag.to_string(), Kind::Text),
        DataRef::DateTime(at) => moment(*at),
        DataRef::DateTimeIso(at) => (at.clone(), Kind::Date),
        DataRef::DurationIso(at) => (at.clone(), Kind::Text),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(Cell { text, kind })
}

/// A number with the 15 digits Excel shows and means.
fn number(n: f64) -> Option<String> {
    if !n.is_finite() {
        return None;
    }
    let rounded: f64 = format!("{n:.14e}").parse().ok()?;
    // `{}` never writes an exponent.
    Some(if rounded == 0.0 { "0".to_owned() } else { rounded.to_string() })
}

fn moment(at: ExcelDateTime) -> (String, Kind) {
    if at.is_duration() || (0.0..1.0).contains(&at.as_f64()) {
        // A length of time, or a time of day without a day.
        #[allow(clippy::cast_possible_truncation)]
        let seconds = (at.as_f64() * 86_400.0).round() as i64;
        let (sign, seconds) = (if seconds < 0 { "-" } else { "" }, seconds.abs());
        let text = format!("{sign}{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
        return (text, Kind::Text);
    }
    let (year, month, day, hour, minute, second, _) = at.to_ymd_hms_milli();
    let date = format!("{year:04}-{month:02}-{day:02}");
    let text = match (hour, minute, second) {
        (0, 0, 0) => date,
        _ => format!("{date}T{hour:02}:{minute:02}:{second:02}"),
    };
    (text, Kind::Date)
}

fn too_wide(line: u32) -> TableError {
    TableError::refused(422, format!("line {line} has more than {MAX_COLUMNS} columns"))
}

fn unreadable(why: &str) -> TableError {
    TableError::refused(422, format!("this workbook can't be read: {why}"))
}

fn xlsx_error(error: XlsxError) -> TableError {
    match error {
        XlsxError::Password => unreadable("it is protected with a password"),
        XlsxError::NotAWorksheet(_) => unreadable("this sheet is a chart, not a table"),
        other => unreadable(&other.to_string()),
    }
}

fn xls_error(error: XlsError) -> TableError {
    match error {
        XlsError::Password => unreadable("it is protected with a password"),
        XlsError::CellLimitExceeded { .. } => {
            TableError::refused(413, "the cells of this workbook are spread too far; save it as .xlsx")
        }
        other => unreadable(&other.to_string()),
    }
}

/// That a ZIP file is a workbook, and that it doesn't unpack to more than a machine can hold. The sizes
/// it states of itself are not believed.
fn check_parts(bytes: &[u8], most_sheets: u64, most_others: u64) -> Result<()> {
    let damaged = |_| unreadable("it is damaged");
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(damaged)?;
    let names: Vec<String> =
        zip.file_names().flatten().map(|name| name.replace('\\', "/").to_lowercase()).collect();
    let has = |name: &str| names.iter().any(|n| n.trim_start_matches('/') == name);
    if !names.iter().any(|name| name.ends_with("workbook.xml")) {
        return Err(TableError::refused(
            422,
            if has("xl/workbook.bin") || has("mimetype") {
                "this kind of workbook isn't read; save it as .xlsx or CSV"
            } else {
                "this isn't a CSV or Excel file"
            },
        ));
    }
    let (mut sheets, mut others) = (0, 0);
    for at in 0..zip.len() {
        let part = zip.by_index(at).map_err(damaged)?;
        let name = part.name().map_err(damaged)?.replace('\\', "/").to_lowercase();
        let (sum, most) = match () {
            // A workbook can say that any part is a sheet of it, also one that is named as a picture.
            () if name.contains("worksheets/") || !(name.ends_with(".xml") || name.ends_with(".rels")) => {
                (&mut sheets, most_sheets)
            }
            () => (&mut others, most_others),
        };
        let mut limited = part.take(most - *sum + 1);
        *sum += std::io::copy(&mut limited, &mut std::io::sink()).map_err(|_| unreadable("it is damaged"))?;
        if *sum > most {
            return Err(TableError::refused(413, "this workbook unpacks to more than an import reads"));
        }
    }
    Ok(())
}

/// Web pages and old XML workbooks go by the name of `.xls`.
fn refuse_markup(text: &str) -> Result<()> {
    let start: String = text.trim_start().chars().take(200).collect::<String>().to_lowercase();
    if ["<!doctype", "<html", "<table", "<head", "<meta", "<?xml"].iter().any(|tag| start.starts_with(tag)) {
        let detail =
            "this is a web page or an XML file; open it in a spreadsheet program and save it as .xlsx";
        return Err(TableError::refused(422, detail));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn every_part_of_a_workbook_counts() {
        let book = |part: &str| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for (name, size) in [("xl/workbook.xml", 10), (part, 1_000)] {
                zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(&vec![b' '; size]).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        for (part, sheets, others) in [
            ("xl/worksheets/sheet1.xml", 999, 10),
            ("xl/media/a.png", 999, 10),
            ("xl/sharedStrings.xml", 0, 1_009),
        ] {
            assert!(check_parts(&book(part), sheets, others).is_err(), "{part}");
            assert!(check_parts(&book(part), sheets + 1, others + 1).is_ok(), "{part}");
        }
    }
}
