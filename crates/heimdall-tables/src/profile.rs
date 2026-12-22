//! What the columns of a table hold, by rules that need no model: how many cells, what kind of value,
//! in which order its dates are and what stands before its decimals.

use std::collections::BTreeMap;

use heimdall_ftm::{PropertyType, normalize};
use serde::Serialize;

use crate::error::Result;
use crate::mapping::{ColumnRead, is_blank};
use crate::propose::{Meaning, meaning_of};
use crate::table::{Cell, Kind, Row, Table, letters};
use crate::value::{
    DateRead, Dates, Decimal, Hint, NumberRead, date_hint, decimal_hint, read_date, read_number, since_1970,
};

/// Values of a column looked at to tell its kind.
const SAMPLE: usize = 1_000;
const EXAMPLES: usize = 5;
/// Characters of an example.
const EXAMPLE_LENGTH: usize = 200;
/// Rows shown as they are.
pub const SHOWN_ROWS: usize = 50;

/// What the values of a column look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Looks {
    Empty,
    Email,
    Url,
    Ip,
    Domain,
    Lei,
    Date,
    Phone,
    Country,
    Gender,
    Number,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Column {
    pub name: String,
    /// Its letter in a spreadsheet.
    pub letter: String,
    #[serde(skip)]
    pub at: usize,
    /// Rows with a value in it.
    pub filled: usize,
    pub looks: Looks,
    /// The order of its dates, when it has any and they give it away.
    pub dates: Option<Dates>,
    /// Some of its dates can be two days, and nothing says which.
    pub dates_unclear: bool,
    pub decimal: Option<Decimal>,
    /// Some of its numbers can be thousands or fractions.
    pub decimal_unclear: bool,
    /// The first values, each once.
    pub examples: Vec<String>,
    /// The words taken for "nothing".
    pub blanks: Vec<String>,
    #[serde(skip)]
    pub meaning: Option<Meaning>,
}

impl Column {
    /// How it is read: as the mapping says, else as worked out.
    pub fn read(&self, said: Option<&ColumnRead>) -> ColumnRead {
        let said = said.cloned().unwrap_or_default();
        ColumnRead { dates: said.dates.or(self.dates), decimal: said.decimal.or(self.decimal), ..said }
    }
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub columns: Vec<Column>,
    /// Rows below the header that hold something.
    pub rows: usize,
    pub first: Vec<Row>,
}

#[derive(Default)]
struct Seen {
    filled: usize,
    sample: Vec<Cell>,
    examples: Vec<String>,
    blanks: Vec<String>,
    day_first: usize,
    month_first: usize,
    either: usize,
    point: usize,
    comma: usize,
    thousands: usize,
}

impl Seen {
    fn add(&mut self, cell: &Cell, blanks: Option<&[String]>) {
        let text = cell.text.trim();
        if is_blank(text, blanks) {
            if self.blanks.len() < EXAMPLES && !self.blanks.iter().any(|b| b == text) {
                self.blanks.push(text.to_owned());
            }
            return;
        }
        self.filled += 1;
        if self.examples.len() < EXAMPLES {
            let example: String = text.chars().take(EXAMPLE_LENGTH).collect();
            if !self.examples.contains(&example) {
                self.examples.push(example);
            }
        }
        if self.sample.len() < SAMPLE {
            self.sample.push(cell.clone());
        }
        // Every row counts here: the one date that tells the order may be the last.
        if cell.kind != Kind::Text || text.len() > 40 || !text.contains(['/', '-', '.', ',']) {
            return;
        }
        if text.starts_with(|c: char| c.is_ascii_digit() || c.is_alphabetic()) {
            match date_hint(text) {
                Hint::Dmy => self.day_first += 1,
                Hint::Mdy => self.month_first += 1,
                Hint::Open => self.either += 1,
                Hint::None => {}
            }
        }
        match (decimal_hint(text), read_number(text, None)) {
            (Some(Decimal::Point), _) => self.point += 1,
            (Some(Decimal::Comma), _) => self.comma += 1,
            (None, NumberRead::Either) => self.thousands += 1,
            _ => {}
        }
    }

    fn column(self, at: usize, name: String) -> Column {
        let meaning = meaning_of(&name);
        let looks = looks(&self.sample, meaning);
        let unix = looks == Looks::Date
            && self
                .sample
                .iter()
                .all(|cell| cell.kind != Kind::Date && since_1970(cell.text.trim()).is_some());
        let dates = match (self.day_first, self.month_first) {
            _ if unix => Some(Dates::Unix),
            (1.., 0) => Some(Dates::Dmy),
            (0, 1..) => Some(Dates::Mdy),
            _ => None,
        };
        let decimal = match (self.point, self.comma) {
            (1.., 0) => Some(Decimal::Point),
            (0, 1..) => Some(Decimal::Comma),
            _ => None,
        };
        Column {
            name,
            letter: letters(at),
            at,
            filled: self.filled,
            looks,
            dates_unclear: dates.is_none() && self.either > 0,
            dates,
            decimal_unclear: decimal.is_none() && self.thousands > 0,
            decimal,
            examples: self.examples,
            blanks: self.blanks,
            meaning,
        }
    }
}

impl Profile {
    /// Reads the whole table once.
    pub fn of(table: &mut Table, blanks: Option<&[String]>) -> Result<Self> {
        let mut seen: BTreeMap<usize, Seen> = table.named_columns().map(|at| (at, Seen::default())).collect();
        let (mut rows, mut first) = (0, Vec::new());
        table.each(&mut |row| {
            rows += 1;
            for (at, cell) in &row.cells {
                seen.entry(*at).or_default().add(cell, blanks);
            }
            if first.len() < SHOWN_ROWS {
                first.push(row);
            }
            Ok(true)
        })?;
        let columns = seen.into_iter().map(|(at, seen)| seen.column(at, table.name(at))).collect();
        Ok(Self { columns, rows, first })
    }
}

/// The kind nine of ten values are of.
fn looks(sample: &[Cell], meaning: Option<Meaning>) -> Looks {
    if sample.is_empty() {
        return Looks::Empty;
    }
    let most = |test: &dyn Fn(&str) -> bool| {
        let fits = sample.iter().filter(|cell| test(cell.text.trim())).count();
        fits * 10 >= sample.len() * 9
    };
    let is = |kind: PropertyType| move |text: &str| kind.clean(text).is_some();
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let (about_time, about_phones) =
        (meaning.is_some_and(Meaning::is_date), meaning.is_some_and(Meaning::may_be_a_phone));
    let link = |text: &str| {
        (text.contains("://") || text.starts_with("www.")) && !text.contains(char::is_whitespace)
    };
    let date = |text: &str| {
        // Digits alone are a date only where the header says so, or as 20210304.
        if digits(text) && !about_time && text.len() != 8 {
            return false;
        }
        (about_time && since_1970(text).is_some()) || read_date(text, None) != DateRead::No
    };
    let phone = |text: &str| {
        let count = text.bytes().filter(u8::is_ascii_digit).count();
        let written =
            text.chars().all(|c| c.is_ascii_digit() || " +-()./".contains(c)) && (6..=15).contains(&count);
        written && (about_phones || text.starts_with('+') || (text.starts_with("00") && count > 9))
    };
    let number = |text: &str| {
        let kept = text.trim_start_matches('-');
        let padded =
            kept.len() > 1 && kept.starts_with('0') && !kept.starts_with("0.") && !kept.starts_with("0,");
        !padded && read_number(text, None) != NumberRead::No
    };
    match () {
        () if sample.iter().all(|cell| cell.kind == Kind::Date) => Looks::Date,
        () if most(&is(PropertyType::Email)) => Looks::Email,
        () if most(&link) => Looks::Url,
        () if most(&is(PropertyType::Ip)) => Looks::Ip,
        () if most(&|text| normalize::lei(text).is_ok()) => Looks::Lei,
        () if most(&phone) => Looks::Phone,
        () if most(&date) => Looks::Date,
        () if most(&number) => Looks::Number,
        () if most(&|text| text.contains('.') && !text.contains(' ') && normalize::domain(text).is_ok()) => {
            Looks::Domain
        }
        () if most(&is(PropertyType::Gender)) => Looks::Gender,
        () if most(&is(PropertyType::Country)) => Looks::Country,
        () => Looks::Text,
    }
}
