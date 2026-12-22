//! Dates and numbers as people write them. `03/04/2021` is read only when it is known which order it is
//! in: by the operator's word, or by another value of the column that can be read one way only.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime};

/// The order in which a column writes its dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dates {
    /// Day, month, year.
    Dmy,
    /// Month, day, year.
    Mdy,
    /// Year, month, day, also with two digits for the year.
    Ymd,
    /// Seconds or milliseconds since 1970.
    Unix,
}

/// The character before a column's decimals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decimal {
    #[serde(rename = ".")]
    Point,
    #[serde(rename = ",")]
    Comma,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateRead {
    /// ISO 8601, as exact as the value is.
    Date(String),
    /// The two dates it can be, day first and month first.
    Either(String, String),
    No,
}

/// What a date says about the order of its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// Only day first makes a date of it.
    Dmy,
    /// Only month first.
    Mdy,
    /// Either would.
    Open,
    /// It isn't in an order that could be mistaken.
    None,
}

fn regex(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(error) => panic!("a pattern written in this crate doesn't compile: {error}"),
    }
}

const CLOCK: &str = r"(?:(?:[Tt,]|\s)\s*(\d{1,2}):(\d{2})(?::(\d{2})(?:[.,]\d+)?)?\s*([AaPp])?(?:\.?\s?[Mm]\.?)?\s*(Z|z|UTC|GMT|[+-]\d{2}:?\d{2}|[+-]\d{2})?)?$";

macro_rules! pattern {
    ($name:ident, $start:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| regex(&format!("{}{CLOCK}", $start)));
    };
}

pattern!(YEAR_FIRST, r"^(\d{4})[-/.](\d{1,2})[-/.](\d{1,2})");
pattern!(NUMBERS, r"^(\d{1,2})\s?([-/.])\s?(\d{1,2})\s?[-/.]\s?(\d{4}|\d{2})");
pattern!(
    DAY_NAME,
    r"^(\d{1,2})(?:st|nd|rd|th|er|\.|º)?[\s-]*(?:of |de )?\s*([^\W\d_]+)\.?,?[\s-]*(?:de )?\s*(\d{4}|\d{2})"
);
pattern!(NAME_DAY, r"^([^\W\d_]+)\.?[\s-]+(\d{1,2})(?:st|nd|rd|th)?(?:,\s*|\s+|-)(\d{4})");
static COMPACT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(\d{4})(\d{2})(\d{2})(?:T?(\d{2})(\d{2})(\d{2})(Z?))?$"));
static YEAR_MONTH: LazyLock<Regex> = LazyLock::new(|| regex(r"^(\d{4})[-/.](\d{1,2})$"));
static MONTH_YEAR: LazyLock<Regex> = LazyLock::new(|| regex(r"^(\d{1,2})[-/.](\d{4})$"));
static NAME_YEAR: LazyLock<Regex> = LazyLock::new(|| regex(r"^([^\W\d_]+)\.?(?:,\s*|\s+|-)(?:de )?(\d{4})$"));
/// `Thu Mar 04 12:33:44 +0000 2021`, as Twitter and `date` write it.
static UNIX_DATE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^[A-Z][a-z]{2} ([A-Z][a-z]{2}) +(\d{1,2}) (\d{2}):(\d{2}):(\d{2}) (?:(UTC|GMT|[+-]\d{4}) )?(\d{4})$",
    )
});
static WEEKDAY: LazyLock<Regex> = LazyLock::new(|| regex(r"^[^\W\d_]{2,12}\.?,\s+"));

/// The months in English, German, French, Spanish, Italian, Portuguese, Dutch, Polish, Russian and
/// Ukrainian, by how their names begin.
const MONTHS: [&[&str]; 12] = [
    &["jan", "jän", "ene", "gen", "sty", "янв", "січ"],
    &["feb", "fév", "fev", "lut", "фев", "лют"],
    &["mar", "mär", "mrt", "maa", "мар", "бер"],
    &["apr", "avr", "abr", "kwi", "апр", "кві"],
    &["may", "mai", "mei", "mag", "maj", "май", "мая", "тра"],
    &["jun", "juin", "giu", "cze", "июн", "чер"],
    &["jul", "juil", "lug", "lip", "июл", "лип"],
    &["aug", "aoû", "aou", "ago", "sie", "авг", "сер"],
    &["sep", "set", "wrz", "сен", "вер"],
    &["oct", "okt", "ott", "out", "paź", "окт", "жов"],
    &["nov", "lis", "ноя", "лис"],
    &["dec", "déc", "dez", "dic", "gru", "дек", "гру"],
];

fn month_named(name: &str) -> Option<u8> {
    let name = name.to_lowercase();
    let at = MONTHS.iter().position(|starts| starts.iter().any(|start| name.starts_with(start)))?;
    u8::try_from(at + 1).ok()
}

/// Two digits for a year as Excel takes them: 00 to 29 are 2000 to 2029.
fn full_year(text: &str) -> Option<i32> {
    let year: i32 = text.parse().ok()?;
    match text.len() {
        2 if year < 30 => Some(2000 + year),
        2 => Some(1900 + year),
        _ => (1000..3000).contains(&year).then_some(year),
    }
}

/// A day that exists, as ISO 8601.
fn day(year: Option<i32>, month: Option<u8>, day: &str) -> Option<String> {
    let (year, month, day) = (year?, month?, day.parse::<u8>().ok()?);
    Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// A time of day with its offset from UTC, ready to stand behind a date; empty when none is given.
fn clock(found: &regex::Captures<'_>, first: usize) -> Option<String> {
    let part = |n: usize| found.get(first + n).map(|m| m.as_str());
    let Some(hour) = part(0) else { return Some(String::new()) };
    let (mut hour, minute): (u8, u8) = (hour.parse().ok()?, part(1)?.parse().ok()?);
    if let Some(half) = part(3) {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if half.eq_ignore_ascii_case("p") { 12 } else { 0 };
    }
    let second = part(2).map(str::parse::<u8>).transpose().ok()?;
    if hour > 23 || minute > 59 || second.is_some_and(|s| s > 60) {
        return None;
    }
    let mut out = format!("T{hour:02}:{minute:02}");
    if let Some(second) = second {
        out.push_str(&format!(":{:02}", second.min(59)));
    }
    out.push_str(&part(4).map(offset).unwrap_or_default());
    Some(out)
}

fn offset(zone: &str) -> String {
    match zone {
        "Z" | "z" | "UTC" | "GMT" => "+00:00".to_owned(),
        zone if zone.len() == 3 => format!("{zone}:00"),
        zone if zone.len() == 5 => format!("{}:{}", &zone[..3], &zone[3..]),
        zone => zone.to_owned(),
    }
}

/// Reads a date, in the order its column has when that is known.
pub fn read_date(text: &str, order: Option<Dates>) -> DateRead {
    read(text, order).0
}

/// What the value says about its column's order.
pub fn date_hint(text: &str) -> Hint {
    read(text, None).1
}

fn read(text: &str, order: Option<Dates>) -> (DateRead, Hint) {
    let text = text.trim();
    let text = &text[WEEKDAY.find(text).map_or(0, |found| found.end())..];
    // Nothing that is a date is longer, and it keeps the patterns off long text.
    if text.len() > 64 || !text.bytes().any(|b| b.is_ascii_digit()) {
        return (DateRead::No, Hint::None);
    }
    if order == Some(Dates::Unix) {
        return (since_1970(text).map_or(DateRead::No, DateRead::Date), Hint::None);
    }
    if let Some(found) = NUMBERS.captures(text) {
        return in_numbers(&found, order);
    }
    (one_way(text).map_or(DateRead::No, DateRead::Date), Hint::None)
}

/// `3/4/2021` and its like.
fn in_numbers(found: &regex::Captures<'_>, order: Option<Dates>) -> (DateRead, Hint) {
    let no = (DateRead::No, Hint::None);
    let (a, b, c) = (&found[1], &found[3], &found[4]);
    let Some(clock) = clock(found, 5) else { return no };
    if order == Some(Dates::Ymd) && a.len() == 2 && c.len() == 2 {
        let read = day(full_year(a), b.parse().ok(), c);
        return (read.map_or(DateRead::No, |day| DateRead::Date(day + &clock)), Hint::None);
    }
    let year = full_year(c);
    let day_first = day(year, b.parse().ok(), a).map(|day| day + &clock);
    let month_first = day(year, a.parse().ok(), b).map(|day| day + &clock);
    // Points stand between the parts only where the day comes first.
    let order = if &found[2] == "." && order.is_none() { Some(Dates::Dmy) } else { order };
    let hint = match (&day_first, &month_first) {
        (Some(d), Some(m)) if d == m => Hint::None,
        (Some(_), Some(_)) if order.is_some() => Hint::Dmy,
        (Some(_), Some(_)) => Hint::Open,
        (Some(_), None) => Hint::Dmy,
        (None, Some(_)) => Hint::Mdy,
        (None, None) => Hint::None,
    };
    let read = match (day_first, month_first) {
        (Some(d), _) if order == Some(Dates::Dmy) => DateRead::Date(d),
        (_, Some(m)) if order == Some(Dates::Mdy) => DateRead::Date(m),
        // Said to be one way and only a date the other way: something is wrong with it.
        _ if matches!(order, Some(Dates::Dmy | Dates::Mdy)) => DateRead::No,
        (Some(d), Some(m)) if d == m => DateRead::Date(d),
        (Some(d), Some(m)) => DateRead::Either(d, m),
        (Some(one), None) | (None, Some(one)) => DateRead::Date(one),
        (None, None) => DateRead::No,
    };
    (read, hint)
}

/// Every other way of writing a date, none of which can be mistaken.
fn one_way(text: &str) -> Option<String> {
    let number = |text: &str| text.parse::<u8>().ok();
    if let Some(found) = YEAR_FIRST.captures(text) {
        return Some(day(full_year(&found[1]), number(&found[2]), &found[3])? + &clock(&found, 4)?);
    }
    if let Some(found) = COMPACT.captures(text) {
        let date = day(full_year(&found[1]), number(&found[2]), &found[3])?;
        let Some(hour) = found.get(4) else { return Some(date) };
        let (hour, minute, second) = (number(hour.as_str())?, number(&found[5])?, number(&found[6])?);
        let zone = if found[7].is_empty() { "" } else { "+00:00" };
        let real = hour < 24 && minute < 60 && second < 60;
        return real.then(|| format!("{date}T{hour:02}:{minute:02}:{second:02}{zone}"));
    }
    if let Some(found) = DAY_NAME.captures(text) {
        return Some(day(full_year(&found[3]), month_named(&found[2]), &found[1])? + &clock(&found, 4)?);
    }
    if let Some(found) = NAME_DAY.captures(text) {
        return Some(day(full_year(&found[3]), month_named(&found[1]), &found[2])? + &clock(&found, 4)?);
    }
    if let Some(found) = UNIX_DATE.captures(text) {
        let date = day(full_year(&found[7]), month_named(&found[1]), &found[2])?;
        let zone = found.get(6).map(|zone| offset(zone.as_str())).unwrap_or_default();
        return Some(format!("{date}T{}:{}:{}{zone}", &found[3], &found[4], &found[5]));
    }
    let year_and_month = |year: &str, month: Option<u8>| {
        let (year, month) = (full_year(year)?, month.filter(|m| (1..=12).contains(m))?);
        Some(format!("{year:04}-{month:02}"))
    };
    if let Some(found) = YEAR_MONTH.captures(text) {
        return year_and_month(&found[1], number(&found[2]));
    }
    if let Some(found) = MONTH_YEAR.captures(text) {
        return year_and_month(&found[2], number(&found[1]));
    }
    if let Some(found) = NAME_YEAR.captures(text) {
        return year_and_month(&found[2], month_named(&found[1]));
    }
    let is_year = text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit());
    is_year.then(|| full_year(text)).flatten().map(|year| year.to_string())
}

/// Ten digits are seconds since 1970, thirteen are milliseconds; both reach from 2001 to 2286.
pub fn since_1970(text: &str) -> Option<String> {
    let whole = text.split_once(['.', ',']).map_or(text, |(whole, _)| whole);
    if !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: i64 = match whole.len() {
        10 => whole.parse().ok()?,
        13 => whole[..10].parse().ok()?,
        _ => return None,
    };
    let at = OffsetDateTime::from_unix_timestamp(seconds).ok()?;
    let (hour, minute, second) = at.to_hms();
    Some(format!("{}T{hour:02}:{minute:02}:{second:02}+00:00", at.date()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberRead {
    /// Digits, a point before the decimals, a minus sign.
    Number(String),
    /// `1,234`: a thousand or a fraction.
    Either,
    No,
}

/// Reads a number, by its column's decimal character when that is known.
pub fn read_number(text: &str, decimal: Option<Decimal>) -> NumberRead {
    read_parts(text, decimal).0
}

/// The decimal character this number can only have.
pub fn decimal_hint(text: &str) -> Option<Decimal> {
    read_parts(text, None).1
}

fn read_parts(text: &str, decimal: Option<Decimal>) -> (NumberRead, Option<Decimal>) {
    let no = (NumberRead::No, None);
    if text.len() > 64 {
        return no;
    }
    let text = text.trim();
    let (text, bracketed) = match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inside) => (inside, true),
        None => (text, false),
    };
    let money = |c: char| c.is_whitespace() || "$€£¥₽₴₹₺₿₩₪".contains(c);
    let mut rest = text.trim_matches(money);
    let mut minus = bracketed;
    if let Some(positive) = rest.strip_prefix(['-', '−']) {
        (rest, minus) = (positive, !minus);
    } else if let Some(positive) = rest.strip_prefix('+') {
        rest = positive;
    }
    let rest = rest.trim_start_matches(money);
    // What stands between the digits, and how many follow each.
    let mut marks: Vec<(char, usize)> = Vec::new();
    let mut digits = String::new();
    let mut lead = 0;
    for c in rest.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            match marks.last_mut() {
                Some((_, after)) => *after += 1,
                None => lead += 1,
            }
        } else if matches!(c, '.' | ',' | '\'' | '’') || c.is_whitespace() {
            marks.push((if c.is_whitespace() { ' ' } else { c }, 0));
        } else {
            return no;
        }
    }
    if digits.is_empty() || marks.iter().any(|(_, after)| *after == 0) {
        return no;
    }
    let as_mark = |d: Decimal| if d == Decimal::Point { '.' } else { ',' };
    let of_mark = |c: char| match c {
        '.' => Some(Decimal::Point),
        ',' => Some(Decimal::Comma),
        _ => None,
    };
    let last = marks.last().copied();
    // The last mark is before the decimals when it is the only one of its kind.
    let single = |mark: char| marks.iter().filter(|(c, _)| *c == mark).count() == 1;
    let (fraction, hint, open) = match last {
        None => (0, None, false),
        Some((mark, after)) => match of_mark(mark) {
            // A space or an apostrophe is only ever between thousands.
            None => (0, None, false),
            Some(kind) => {
                let other = if kind == Decimal::Point { Decimal::Comma } else { Decimal::Point };
                if !single(mark) {
                    (0, Some(other), false)
                } else if marks.len() > 1 || after != 3 || lead > 3 || lead == 0 || digits.starts_with('0') {
                    (after, Some(kind), false)
                } else {
                    match decimal {
                        Some(d) if as_mark(d) == mark => (after, None, false),
                        Some(_) => (0, None, false),
                        None => (0, None, true),
                    }
                }
            }
        },
    };
    let groups = if fraction > 0 { &marks[..marks.len() - 1] } else { &marks[..] };
    let same = groups.windows(2).all(|pair| pair[0].0 == pair[1].0);
    let thousands =
        groups.iter().all(|(_, after)| *after == 3) && (groups.is_empty() || (1..=3).contains(&lead));
    if !same || !thousands || (decimal.is_some() && hint.is_some() && hint != decimal) {
        return no;
    }
    if open {
        return (NumberRead::Either, None);
    }
    let (whole, part) = digits.split_at(digits.len() - fraction);
    let whole = if whole.is_empty() { "0" } else { whole };
    let sign = if minus { "-" } else { "" };
    let text = if part.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{part}") };
    (NumberRead::Number(text), hint)
}

/// A long number a spreadsheet program has cut down to `4.47701E+11`: what it was is lost.
pub fn is_shortened(text: &str) -> bool {
    static SHORTENED: LazyLock<Regex> = LazyLock::new(|| regex(r"^-?\d([.,]\d+)?E\+\d{2,}$"));
    SHORTENED.is_match(text.trim())
}

/// Whether this is a value rather than the name of a column. A year can be either, and counts as a name.
pub fn looks_like_a_value(text: &str) -> bool {
    let text = text.trim();
    let is_year = text.len() == 4 && matches!(full_year(text), Some(1800..=2100));
    let is_link = ["http://", "https://", "www."].iter().any(|start| text.starts_with(start));
    !is_year
        && (read_number(text, None) != NumberRead::No
            || read_date(text, None) != DateRead::No
            || is_link
            || (text.contains('@') && heimdall_ftm::PropertyType::Email.clean(text).is_some())
            || heimdall_ftm::PropertyType::Ip.clean(text).is_some()
            || (text.starts_with('+') && heimdall_ftm::PropertyType::Phone.clean(text).is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_as_written() {
        for (text, want) in [
            ("2021-03-04", "2021-03-04"),
            ("2021/3/4 7:05", "2021-03-04T07:05"),
            ("2021-03-04T12:30:15.123Z", "2021-03-04T12:30:15+00:00"),
            ("2021-03-04 12:30:15 +0200", "2021-03-04T12:30:15+02:00"),
            ("20210304", "2021-03-04"),
            ("20210304T123015Z", "2021-03-04T12:30:15+00:00"),
            ("4.3.2021", "2021-03-04"),
            ("04.03.21, 18:05 ", "2021-03-04T18:05"),
            ("31/12/1999", "1999-12-31"),
            ("12/31/1999 11:59 PM", "1999-12-31T23:59"),
            ("5/5/2020", "2020-05-05"),
            ("4 March 2021", "2021-03-04"),
            ("4th of Mar 2021", "2021-03-04"),
            ("04-Mar-21", "2021-03-04"),
            ("March 4, 2021 9:00 am", "2021-03-04T09:00"),
            ("4. März 2021", "2021-03-04"),
            ("4 de marzo de 2021", "2021-03-04"),
            ("1er août 2021", "2021-08-01"),
            ("4 марта 2021", "2021-03-04"),
            ("Thu, 4 Mar 2021 12:30:15 +0000", "2021-03-04T12:30:15+00:00"),
            ("Thu Mar 04 12:33:44 +0000 2021", "2021-03-04T12:33:44+00:00"),
            ("Mar 2021", "2021-03"),
            ("03/2021", "2021-03"),
            ("2021-03", "2021-03"),
            ("1964", "1964"),
        ] {
            assert_eq!(read_date(text, None), DateRead::Date(want.to_owned()), "{text}");
        }
        for text in [
            "",
            "n/a",
            "31/02/2021",
            "32.1.2020",
            "13/13/2020",
            "2021-13-01",
            "12345",
            "0999",
            "25:00",
            "4 Foo 2021",
            "3/4",
            "1/2/3/2020",
            "2021-03-04 25:00",
        ] {
            assert_eq!(read_date(text, None), DateRead::No, "{text}");
        }
    }

    #[test]
    fn a_date_that_can_be_two_waits_for_the_order() {
        let either = DateRead::Either("2021-04-03".to_owned(), "2021-03-04".to_owned());
        assert_eq!(read_date("03/04/2021", None), either);
        assert_eq!(read_date("03/04/2021", Some(Dates::Dmy)), DateRead::Date("2021-04-03".to_owned()));
        assert_eq!(read_date("03/04/2021", Some(Dates::Mdy)), DateRead::Date("2021-03-04".to_owned()));
        // The operator's word goes: this isn't a date with the month first.
        assert_eq!(read_date("31/12/1999", Some(Dates::Mdy)), DateRead::No);
        assert_eq!(read_date("21-03-04", Some(Dates::Ymd)), DateRead::Date("2021-03-04".to_owned()));
        assert_eq!(read_date("2021-03-04", Some(Dates::Mdy)), DateRead::Date("2021-03-04".to_owned()));
        let hints =
            ["03/04/2021", "31/12/1999", "12/31/1999", "5/5/2020", "3.4.2021", "2021-03-04"].map(date_hint);
        assert_eq!(hints, [Hint::Open, Hint::Dmy, Hint::Mdy, Hint::None, Hint::Dmy, Hint::None]);
        let unix = |text| read_date(text, Some(Dates::Unix));
        assert_eq!(unix("1614861224"), DateRead::Date("2021-03-04T12:33:44+00:00".to_owned()));
        assert_eq!(unix("1614861224123"), unix("1614861224"));
        assert_eq!(unix("4 March 2021"), DateRead::No);
    }

    #[test]
    fn numbers_are_read_as_written() {
        for (text, want) in [
            ("1234", "1234"),
            ("-12.5", "-12.5"),
            ("1,234.50", "1234.50"),
            ("1.234,50", "1234.50"),
            ("1 234,5", "1234.5"),
            ("1\u{a0}234\u{a0}567", "1234567"),
            ("1'234'567.89", "1234567.89"),
            ("1,234,567", "1234567"),
            ("$1,234.00", "1234.00"),
            ("1.234,00 €", "1234.00"),
            ("(12.50)", "-12.50"),
            ("0.125", "0.125"),
            (".5", "0.5"),
            ("1234.500", "1234.500"),
        ] {
            assert_eq!(read_number(text, None), NumberRead::Number(want.to_owned()), "{text}");
        }
        for text in ["", "abc", "1,23,4", "1.2.3", "12,34,567.8", "1-2", "1.", "12%", "1.234.56"] {
            assert_eq!(read_number(text, None), NumberRead::No, "{text}");
        }
        assert_eq!(read_number("1,234", None), NumberRead::Either);
        assert_eq!(read_number("1,234", Some(Decimal::Comma)), NumberRead::Number("1.234".to_owned()));
        assert_eq!(read_number("1,234", Some(Decimal::Point)), NumberRead::Number("1234".to_owned()));
        assert_eq!(read_number("1,5", Some(Decimal::Point)), NumberRead::No);
        assert_eq!(decimal_hint("1.234.567"), Some(Decimal::Comma));
        assert_eq!(decimal_hint("1,5"), Some(Decimal::Comma));
        assert_eq!(decimal_hint("12"), None);
        assert!(is_shortened("4.47701E+11") && !is_shortened("12E4") && !is_shortened("A4E+11"));
    }

    #[test]
    fn names_of_columns_are_told_from_values() {
        for text in ["Name", "Date of birth", "2021", "Phone no. 2", "E-mail", "Q1"] {
            assert!(!looks_like_a_value(text), "{text}");
        }
        for text in
            ["12", "a@example.com", "https://x.example", "+442079460000", "4 May 2020", "1,234", "10.0.0.1"]
        {
            assert!(looks_like_a_value(text), "{text}");
        }
    }
}
