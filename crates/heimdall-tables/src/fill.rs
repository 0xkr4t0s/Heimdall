//! Rows turned into a batch by a mapping (GRAPH-009). Every value keeps the row it came from, and
//! everything that can't be used is counted by column and reason. No database.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use heimdall_core::canonical::canonical_json;
use heimdall_ftm::{Property, PropertyType, Schema, normalize, value_norm};
use heimdall_graph::imports::{Batch, Place};
use serde::Serialize;
use serde_json::json;

use crate::error::{Result, TableError};
use crate::mapping::{ColumnRead, Gather, Mapping, ValueFrom, ends};
use crate::profile::Profile;
use crate::table::{Cell, Kind, Row, Table};
use crate::value::{DateRead, NumberRead, is_shortened, read_date, read_number};

/// Lines named for each reason something was left out.
const LINES: usize = 5;
/// Characters of a value a message quotes.
const QUOTED: usize = 80;

/// Values of a column, or a link, that weren't used, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub column: Option<String>,
    pub thing: String,
    pub prop: Option<String>,
    pub reason: String,
    pub count: usize,
    /// The first of them.
    pub lines: Vec<u32>,
    pub example: Option<String>,
}

/// A table as the entities it speaks of.
#[derive(Debug)]
pub struct Filled {
    pub batch: Batch,
    pub rows: usize,
    pub left_out: Vec<LeftOut>,
    /// Columns that hold something the mapping doesn't use.
    pub unused: Vec<String>,
}

enum Part {
    /// Places of columns, and what stands between them.
    Columns(Vec<usize>, String),
    Text(String),
    Thing(usize),
}

struct Prop {
    prop: &'static Property,
    /// Its place in the type: two things of a row can be one entity (a caller who was called).
    nth: u16,
    parts: Vec<Part>,
}

struct Plan {
    key: String,
    schema: &'static Schema,
    /// The columns that tell it, each with the property it fills, by whose rules it is compared.
    same_by: Vec<(usize, Option<&'static Property>)>,
    props: Vec<Prop>,
    ends: Option<(&'static str, &'static str)>,
    /// It has a country, by which `heimdall-ftm` reads national phone numbers.
    has_country: bool,
    gather: Option<Option<usize>>,
}

/// The rows of one pair so far.
struct Gathered {
    line: u32,
    count: usize,
    first: Option<(String, u32)>,
    last: Option<(String, u32)>,
}

/// A thing of the row being read.
struct Found {
    id: String,
    /// Property and value.
    values: Vec<(usize, String)>,
}

struct Filler<'a> {
    plans: Vec<Plan>,
    names: HashMap<usize, String>,
    reads: HashMap<usize, ColumnRead>,
    mapping: &'a Mapping,
    file: String,
    sheet: Option<Arc<str>>,
    batch: Batch,
    /// What the batch has, so that a value on a thousand rows is stated once, where it first stands.
    stated: HashSet<(u32, u16, String)>,
    ids: HashMap<String, u32>,
    pairs: HashMap<(usize, String), Gathered>,
    order: Vec<(usize, String)>,
    left_out: BTreeMap<(usize, Option<usize>, Option<String>, String), LeftOut>,
}

/// Reads every row of the table by the mapping, which has to pass [`Mapping::check`] for its columns.
pub fn fill(table: &mut Table, profile: &Profile, mapping: &Mapping, sha256: &str) -> Result<Filled> {
    let places: HashMap<&str, usize> = profile.columns.iter().map(|c| (c.name.as_str(), c.at)).collect();
    let plans = (0..mapping.things.len()).map(|n| plan(mapping, n, &places));
    let mut filler = Filler {
        plans: plans.collect::<Result<_>>()?,
        names: profile.columns.iter().map(|c| (c.at, c.name.clone())).collect(),
        reads: profile.columns.iter().map(|c| (c.at, c.read(mapping.columns.get(&c.name)))).collect(),
        mapping,
        file: sha256.chars().take(12).collect(),
        sheet: table.reading.sheet.as_deref().map(Arc::from),
        batch: Batch::new(),
        stated: HashSet::new(),
        ids: HashMap::new(),
        pairs: HashMap::new(),
        order: Vec::new(),
        left_out: BTreeMap::new(),
    };
    let mut rows = 0;
    table.each(&mut |row| {
        rows += 1;
        filler.row(&row)?;
        Ok(true)
    })?;
    filler.finish_pairs()?;
    let used = mapping.used();
    let unused = profile.columns.iter().filter(|c| c.filled > 0 && !used.contains(c.name.as_str()));
    let mut left_out: Vec<LeftOut> = filler.left_out.into_values().collect();
    left_out.sort_by_key(|left| std::cmp::Reverse(left.count));
    Ok(Filled { rows, left_out, unused: unused.map(|c| c.name.clone()).collect(), batch: filler.batch })
}

fn plan(mapping: &Mapping, n: usize, places: &HashMap<&str, usize>) -> Result<Plan> {
    // The mapping was checked, so none of this happens.
    let wrong = || TableError::refused(422, "the mapping doesn't fit the table");
    let thing = &mapping.things[n];
    let schema = heimdall_ftm::model().get(&thing.schema).ok_or_else(wrong)?;
    let place = |name: &String| places.get(name.as_str()).copied().ok_or_else(wrong);
    let mut props = Vec::new();
    for (name, froms) in &thing.props {
        let prop = schema.get(name).ok_or_else(wrong)?;
        let mut parts = Vec::new();
        for from in froms {
            parts.push(match from {
                ValueFrom::Column(name) => Part::Columns(vec![place(name)?], String::new()),
                ValueFrom::Joined(joined) => Part::Columns(
                    joined.columns.iter().map(place).collect::<Result<_>>()?,
                    joined.with.clone(),
                ),
                ValueFrom::Text(text) => Part::Text(text.clone()),
                ValueFrom::Thing(key) => {
                    Part::Thing(mapping.things.iter().position(|t| t.key == *key).ok_or_else(wrong)?)
                }
            });
        }
        let nth = schema.properties().position(|p| p.name == *name).and_then(|p| u16::try_from(p).ok());
        props.push(Prop { prop, nth: nth.unwrap_or(u16::MAX), parts });
    }
    let fills = |column: usize| {
        let of = |part: &Part| matches!(part, Part::Columns(places, _) if *places == [column]);
        props.iter().find(|prop| prop.parts.iter().any(of)).map(|prop| prop.prop)
    };
    let same_by =
        thing.same_by.iter().map(|name| place(name).map(|at| (at, fills(at)))).collect::<Result<_>>()?;
    let gather = match &thing.gather {
        Some(Gather { date }) => Some(date.as_ref().map(place).transpose()?),
        None => None,
    };
    let has_country = props.iter().any(|p| p.prop.prop_type == PropertyType::Country && p.prop.matchable);
    Ok(Plan { key: thing.key.clone(), schema, same_by, props, ends: ends(schema), has_country, gather })
}

/// Why a value can't be used: a few words, and what the value was.
struct Unusable {
    reason: String,
    value: String,
}

impl Filler<'_> {
    fn place(&self, line: u32) -> Place {
        Place { sheet: self.sheet.clone(), line }
    }

    /// The filled cell of a column.
    fn cell<'r>(&self, row: &'r Row, column: usize) -> Option<&'r Cell> {
        row.get(column).filter(|cell| !self.mapping.is_blank(&cell.text))
    }

    fn row(&mut self, row: &Row) -> Result<()> {
        self.batch.count_line();
        let mut found: Vec<Option<Found>> = Vec::new();
        for n in 0..self.plans.len() {
            let thing = if self.plans[n].ends.is_none() { self.thing(n, row) } else { None };
            found.push(thing);
        }
        for n in 0..self.plans.len() {
            if self.plans[n].ends.is_some() {
                found[n] = self.link(n, row, &found);
            }
        }
        if found.iter().all(Option::is_none) {
            let place = self.place(row.line);
            self.batch.report(&place, None, "nothing in this row can be used");
            self.batch.skip_line();
            return Ok(());
        }
        let ids: Vec<Option<String>> = found.iter().map(|f| f.as_ref().map(|f| f.id.clone())).collect();
        for (n, thing) in found.into_iter().enumerate() {
            let Some(Found { id, mut values }) = thing else { continue };
            let mut again = false;
            if let Some(date) = self.plans[n].gather {
                again = self.gather(n, &id, row, date);
            }
            for (at, prop) in self.plans[n].props.iter().enumerate() {
                let is_end =
                    self.plans[n].ends.is_some_and(|(a, b)| prop.prop.name == a || prop.prop.name == b);
                // The pair's first row says which end is which.
                if again && is_end {
                    continue;
                }
                for part in &prop.parts {
                    if let Part::Thing(to) = part
                        && let Some(id) = &ids[*to]
                    {
                        values.push((at, id.clone()));
                    }
                }
            }
            self.state(n, id, row.line, values)?;
        }
        Ok(())
    }

    /// What the row says of a thing; `None` when it says nothing of it.
    fn thing(&mut self, n: usize, row: &Row) -> Option<Found> {
        let (values, from_row) = self.values(n, row);
        if !from_row {
            return None;
        }
        Some(Found { id: self.identity(n, row), values })
    }

    fn link(&mut self, n: usize, row: &Row, found: &[Option<Found>]) -> Option<Found> {
        let plan = &self.plans[n];
        let (source, target) = plan.ends?;
        let end = |name: &str| {
            let parts = plan.props.iter().filter(|p| p.prop.name == name).flat_map(|p| &p.parts);
            let things =
                parts.filter_map(|part| if let Part::Thing(to) = part { found[*to].as_ref() } else { None });
            things.map(|thing| thing.id.clone()).next()
        };
        let (a, b) = (end(source), end(target));
        let (Some(a), Some(b)) = (a, b) else {
            self.leave_out(n, None, None, row.line, "one end of the link is empty".to_owned(), None);
            return None;
        };
        if a == b {
            self.leave_out(n, None, None, row.line, "both ends are the same thing".to_owned(), None);
            return None;
        }
        let id = if plan.gather.is_some() {
            let mut pair = [a, b];
            // "Knows" holds both ways; "called" is a role, and goes one way.
            if !plan.schema.edge_directed && !plan.props.iter().any(|p| p.prop.name == "role") {
                pair.sort();
            }
            format!("link {} {}", plan.key, canonical_json(&json!(pair)))
        } else {
            self.identity(n, row)
        };
        Some(Found { id, values: self.values(n, row).0 })
    }

    /// The id a thing has in this file: by the columns that tell it, or by its row when it has none
    /// or one of them is empty. What is empty is unknown, and two unknowns aren't the same.
    fn identity(&self, n: usize, row: &Row) -> String {
        let plan = &self.plans[n];
        let mut told = Vec::new();
        for (column, prop) in &plan.same_by {
            let Some(cell) = self.cell(row, *column) else {
                told.clear();
                break;
            };
            // With its property: customer 17 isn't employee 17.
            told.push((prop.map(|prop| &prop.name), self.compared(plan, *column, *prop, cell)));
        }
        if told.is_empty() {
            let sheet = self.sheet.as_deref().map(|sheet| format!(" of {sheet}")).unwrap_or_default();
            // The file's hash: rows of two files loaded under one source are different things.
            return format!("{} on row {}{sheet} in {}", plan.key, row.line, self.file);
        }
        format!("{} {}", plan.schema.name, canonical_json(&json!(told)))
    }

    /// A value as it is compared: `+44 20 7946 0000` and `+442079460000` are one number.
    fn compared(&self, plan: &Plan, column: usize, prop: Option<&'static Property>, cell: &Cell) -> String {
        if let Some(prop) = prop
            && let Ok(text) = self.convert(plan, prop, column, cell.text.trim(), cell.kind)
            && let Some(clean) = prop.prop_type.clean(&text)
            && let Some(norm) = value_norm(plan.schema, prop, &clean)
        {
            return norm;
        }
        cell.text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }

    /// The row's values for a thing's properties, those of other things left aside, and whether any
    /// came from the row rather than from the mapping.
    fn values(&mut self, n: usize, row: &Row) -> (Vec<(usize, String)>, bool) {
        let mut values = Vec::new();
        let mut unusable = Vec::new();
        let mut from_row = false;
        let plan = &self.plans[n];
        for (at, prop) in plan.props.iter().enumerate() {
            for part in &prop.parts {
                let (places, with) = match part {
                    Part::Columns(places, with) => (places, with),
                    Part::Text(text) => {
                        values.push((at, text.clone()));
                        continue;
                    }
                    Part::Thing(_) => continue,
                };
                let cells: Vec<(usize, &Cell)> =
                    places.iter().filter_map(|column| Some((*column, self.cell(row, *column)?))).collect();
                let Some((column, first)) = cells.first().copied() else { continue };
                let (text, kind) = if cells.len() == 1 {
                    (first.text.clone(), first.kind)
                } else {
                    let texts: Vec<&str> = cells.iter().map(|(_, cell)| cell.text.trim()).collect();
                    (texts.join(with), Kind::Text)
                };
                let split = self.reads.get(&column).and_then(|read| read.split.as_deref());
                let pieces: Vec<&str> = match split.filter(|_| places.len() == 1 && kind == Kind::Text) {
                    Some(mark) => text.split(mark).collect(),
                    None => vec![&text],
                };
                for piece in pieces.into_iter().map(str::trim).filter(|piece| !self.mapping.is_blank(piece)) {
                    match self.convert(plan, prop.prop, column, piece, kind) {
                        Ok(value) => {
                            from_row = true;
                            values.push((at, value));
                        }
                        Err(why) => unusable.push((at, column, why)),
                    }
                }
            }
        }
        for (at, column, Unusable { reason, value }) in unusable {
            self.leave_out(n, Some(at), Some(column), row.line, reason, Some(value));
        }
        (values, from_row)
    }

    /// A cell's text as the property takes it.
    fn convert(
        &self,
        plan: &Plan,
        prop: &'static Property,
        column: usize,
        text: &str,
        kind: Kind,
    ) -> Result<String, Unusable> {
        let read = self.reads.get(&column).cloned().unwrap_or_default();
        let unusable =
            |reason: &str| Unusable { reason: reason.to_owned(), value: text.chars().take(QUOTED).collect() };
        let kept_as_text =
            matches!(prop.prop_type, PropertyType::Text | PropertyType::Html | PropertyType::Json);
        let is_number = prop.prop_type == PropertyType::Number;
        if !kept_as_text && !is_number {
            // Excel keeps 15 digits and writes zeros for the rest.
            if kind == Kind::Number
                && text.trim_start_matches('-').split('.').next().is_some_and(|w| w.len() > 15)
            {
                return Err(unusable("a number too long for a spreadsheet to keep exactly"));
            }
            if is_shortened(text) {
                return Err(unusable("a long number that was shortened when the file was saved"));
            }
        }
        let value = match prop.prop_type {
            PropertyType::Date if kind != Kind::Date => match read_date(text, read.dates) {
                DateRead::Date(date) => date,
                DateRead::Either(..) => {
                    return Err(unusable("can be two dates; say whether the day or the month comes first"));
                }
                DateRead::No => return Err(unusable("not a date")),
            },
            // What isn't plainly a number is stated as the file has it, which its type allows.
            PropertyType::Number if kind != Kind::Number => match read_number(text, read.decimal) {
                NumberRead::Number(number) => number,
                NumberRead::Either | NumberRead::No => text.to_owned(),
            },
            PropertyType::Phone => {
                let region = read.phone_country.as_deref();
                match prop.prop_type.clean(text).or_else(|| normalize::phone(text, Some(region?)).ok()) {
                    Some(number) => number,
                    None if plan.has_country => text.to_owned(),
                    None => {
                        return Err(unusable(
                            "not a phone number; if it is a national one, say of which country",
                        ));
                    }
                }
            }
            _ => text.to_owned(),
        };
        if prop.prop_type != PropertyType::Phone && prop.prop_type.clean(&value).is_none() {
            return Err(unusable(&format!("not a valid {}", prop.prop_type)));
        }
        Ok(value)
    }

    fn leave_out(
        &mut self,
        n: usize,
        prop: Option<usize>,
        column: Option<usize>,
        line: u32,
        reason: String,
        value: Option<String>,
    ) {
        let name = column.and_then(|at| self.names.get(&at).cloned());
        if let (Some(name), Some(value)) = (&name, &value) {
            let place = self.place(line);
            self.batch.report(&place, None, format!("{name}, \"{value}\": {reason}"));
        }
        let key = (n, prop, name.clone(), reason.clone());
        let plan = &self.plans[n];
        let left = self.left_out.entry(key).or_insert_with(|| LeftOut {
            column: name,
            thing: plan.key.clone(),
            prop: prop.map(|at| plan.props[at].prop.name.clone()),
            reason,
            count: 0,
            lines: Vec::new(),
            example: value,
        });
        left.count += 1;
        if left.lines.len() < LINES {
            left.lines.push(line);
        }
    }

    /// Adds a row to its pair; whether the pair had one before.
    fn gather(&mut self, n: usize, id: &str, row: &Row, date: Option<usize>) -> bool {
        let mut at = None;
        if let Some(column) = date
            && let Some(cell) = self.cell(row, column)
            && let Some(prop) = self.plans[n].schema.get("startDate")
        {
            match self.convert(&self.plans[n], prop, column, cell.text.trim(), cell.kind) {
                // As the graph keeps it, so that times in two zones compare.
                Ok(text) => at = prop.prop_type.clean(&text),
                Err(Unusable { reason, value }) => {
                    self.leave_out(n, None, Some(column), row.line, reason, Some(value));
                }
            }
        }
        let key = (n, id.to_owned());
        let again = self.pairs.contains_key(&key);
        if !again {
            self.order.push(key.clone());
        }
        let pair =
            self.pairs.entry(key).or_insert(Gathered { line: row.line, count: 0, first: None, last: None });
        pair.count += 1;
        if let Some(at) = at {
            if pair.first.as_ref().is_none_or(|(first, _)| at < *first) {
                pair.first = Some((at.clone(), row.line));
            }
            if pair.last.as_ref().is_none_or(|(last, _)| at > *last) {
                pair.last = Some((at, row.line));
            }
        }
        again
    }

    /// Puts values into the batch that it doesn't have yet.
    fn state(&mut self, n: usize, id: String, line: u32, values: Vec<(usize, String)>) -> Result<()> {
        let schema = self.plans[n].schema;
        let known = u32::try_from(self.ids.len()).unwrap_or(u32::MAX);
        let is_new = !self.ids.contains_key(&id);
        let entity = *self.ids.entry(id.clone()).or_insert(known);
        let mut props: Vec<(String, Vec<String>)> = Vec::new();
        for (at, value) in values {
            let Prop { prop, nth, .. } = &self.plans[n].props[at];
            let name = &prop.name;
            if !self.stated.insert((entity, *nth, value.clone())) {
                continue;
            }
            match props.iter_mut().find(|(prop, _)| prop == name) {
                Some((_, values)) => values.push(value),
                None => props.push((name.clone(), vec![value])),
            }
        }
        if is_new || !props.is_empty() {
            let place = self.place(line);
            self.batch.add(id, schema, &place, props)?;
        }
        Ok(())
    }

    /// States how many rows each pair had, and its first and last date.
    fn finish_pairs(&mut self) -> Result<()> {
        for key in std::mem::take(&mut self.order) {
            let Some(pair) = self.pairs.remove(&key) else { continue };
            let (n, id) = key;
            let schema = self.plans[n].schema;
            let times = if pair.count == 1 { "1 time".to_owned() } else { format!("{} times", pair.count) };
            let said =
                [("summary", Some((times, pair.line))), ("startDate", pair.first), ("endDate", pair.last)];
            for (prop, value) in said {
                let Some((value, line)) = value else { continue };
                let place = self.place(line);
                self.batch.add(id.clone(), schema, &place, vec![(prop.to_owned(), vec![value])])?;
            }
        }
        Ok(())
    }
}
