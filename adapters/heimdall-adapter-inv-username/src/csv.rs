//! `csv.DictReader(io.StringIO(text))` of CPython 3.12 with the default `excel` dialect: the state
//! machine of `Modules/_csv.c` (`strict=False`, no escape character, `QUOTE_MINIMAL`), fed the lines
//! `io.StringIO` yields (split after each `\n` only), and `DictReader`'s row building (`restkey` and
//! `restval` `None`). A refusal is `csv.Error`'s message.

/// `csv.field_size_limit()` in the worker: `followthemoney.statement.serialize` raises it from
/// Python's 131,072 to 30 MiB when it is imported, which the backend does (the reference's test kit
/// too). A standalone `import csv` would refuse fields from 131,073 characters.
pub const FIELD_LIMIT: usize = 30 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    StartRecord,
    StartField,
    InField,
    InQuotedField,
    QuoteInQuotedField,
    EatCrnl,
}

/// One input character, or the end of a line (`EOL`).
#[derive(Clone, Copy)]
enum Char {
    C(char),
    Eol,
}

struct Parser {
    state: State,
    fields: Vec<String>,
    field: String,
    field_len: usize,
}

impl Parser {
    fn save_field(&mut self) {
        self.fields.push(std::mem::take(&mut self.field));
        self.field_len = 0;
    }

    fn add_char(&mut self, c: char) -> Result<(), String> {
        if self.field_len >= FIELD_LIMIT {
            return Err(format!("field larger than field limit ({FIELD_LIMIT})"));
        }
        self.field.push(c);
        self.field_len += 1;
        Ok(())
    }

    fn process(&mut self, c: Char) -> Result<(), String> {
        let newline = matches!(c, Char::C('\n' | '\r'));
        let eol = matches!(c, Char::Eol);
        let end_state = if eol { State::StartRecord } else { State::EatCrnl };
        match self.state {
            State::StartRecord => {
                if eol {
                    return Ok(());
                }
                if newline {
                    self.state = State::EatCrnl;
                    return Ok(());
                }
                self.state = State::StartField;
                self.start_field(c, newline, eol, end_state)?;
            }
            State::StartField => self.start_field(c, newline, eol, end_state)?,
            State::InField => {
                if newline || eol {
                    self.save_field();
                    self.state = end_state;
                } else if let Char::C(',') = c {
                    self.save_field();
                    self.state = State::StartField;
                } else if let Char::C(ch) = c {
                    self.add_char(ch)?;
                }
            }
            State::InQuotedField => match c {
                Char::Eol => {}
                Char::C('"') => self.state = State::QuoteInQuotedField,
                Char::C(ch) => self.add_char(ch)?,
            },
            State::QuoteInQuotedField => match c {
                Char::C('"') => {
                    self.add_char('"')?;
                    self.state = State::InQuotedField;
                }
                Char::C(',') => {
                    self.save_field();
                    self.state = State::StartField;
                }
                _ if newline || eol => {
                    self.save_field();
                    self.state = end_state;
                }
                Char::C(ch) => {
                    self.add_char(ch)?;
                    self.state = State::InField;
                }
                Char::Eol => {}
            },
            State::EatCrnl => {
                if newline {
                } else if eol {
                    self.state = State::StartRecord;
                } else {
                    return Err(
                        "new-line character seen in unquoted field - do you need to open the file with \
                                newline=''?"
                            .to_owned(),
                    );
                }
            }
        }
        Ok(())
    }

    fn start_field(&mut self, c: Char, newline: bool, eol: bool, end_state: State) -> Result<(), String> {
        if newline || eol {
            self.save_field();
            self.state = end_state;
        } else if let Char::C('"') = c {
            self.state = State::InQuotedField;
        } else if let Char::C(',') = c {
            self.save_field();
        } else if let Char::C(ch) = c {
            self.add_char(ch)?;
            self.state = State::InField;
        }
        Ok(())
    }
}

/// The lines `io.StringIO(text)` yields: each ends after a `\n`, the last may not.
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// `list(csv.reader(io.StringIO(text)))`.
pub fn records(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut out = Vec::new();
    let mut input = lines(text).into_iter();
    loop {
        let mut p =
            Parser { state: State::StartRecord, fields: Vec::new(), field: String::new(), field_len: 0 };
        loop {
            let Some(line) = input.next() else {
                if p.field_len != 0 || p.state == State::InQuotedField {
                    p.save_field();
                    out.push(p.fields);
                }
                return Ok(out);
            };
            for ch in line.chars() {
                p.process(Char::C(ch))?;
            }
            p.process(Char::Eol)?;
            if p.state == State::StartRecord {
                break;
            }
        }
        out.push(p.fields);
    }
}

/// One `DictReader` row: field name to value, in dict order; `None` is `restval` (a short row).
/// Cells past the field names (`restkey` `None`) are left out: nothing reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DictRow(pub Vec<(String, Option<String>)>);

impl DictRow {
    fn set(&mut self, key: &str, value: Option<String>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    /// `row.get(key)`: None for a missing key or a `None` value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.as_deref())
    }
}

/// `list(csv.DictReader(io.StringIO(text)))`.
pub fn dict_rows(text: &str) -> Result<Vec<DictRow>, String> {
    let mut records = records(text)?.into_iter();
    let Some(fieldnames) = records.next() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for row in records {
        if row.is_empty() {
            continue;
        }
        let mut d = DictRow::default();
        for (name, value) in fieldnames.iter().zip(&row) {
            d.set(name, Some(value.clone()));
        }
        if fieldnames.len() > row.len() {
            for name in &fieldnames[row.len()..] {
                d.set(name, None);
            }
        }
        out.push(d);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_as_python_reads_them() {
        assert_eq!(records("a,b\n1,2\n").unwrap(), vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(records("\n").unwrap(), vec![Vec::<String>::new()]);
        assert_eq!(records("a,\"b\nc\",d\r\n").unwrap(), vec![vec!["a", "b\nc", "d"]]);
        assert_eq!(records("\"x\"y,\"a\"\"b\"").unwrap(), vec![vec!["xy", "a\"b"]]);
        assert_eq!(records("\"open").unwrap(), vec![vec!["open"]]);
        assert!(records("a\rb\n").is_err());
        assert_eq!(records("").unwrap(), Vec::<Vec<String>>::new());
    }
}
