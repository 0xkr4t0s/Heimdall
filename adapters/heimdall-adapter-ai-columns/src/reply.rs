//! What the model answers, and what of it stands: a mapping of the import form
//! (`heimdall_tables::Mapping`, which an adapter crate can't use, so it is written here as JSON).
//!
//! `serde_json` writes the schema's properties in alphabetical order and the model answers in that
//! order, so the names are chosen to read well that way: what a row is, the type before its
//! properties, what is unsure last.

use std::collections::{BTreeMap, HashSet};

use heimdall_adapter_sdk::{StructuredOutput, pystr};
use heimdall_ftm::{Property, PropertyType, Schema, model};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::types::ends;

/// Things kept, as many as a mapping holds.
pub const MAX_THINGS: usize = 20;
/// Entries of `dropped` and `unsure` kept.
const MAX_NOTES: usize = 30;
/// Characters kept of a sentence.
const MAX_SENTENCE: usize = 500;
/// Characters of a mark between or within values.
const MAX_MARK: usize = 10;
/// Characters of a text that holds for every row.
const MAX_TEXT: usize = 100;
/// What such a text may fill. Anything else comes from the rows, or a cell could talk the model into
/// stating it.
const TEXT_FILLS: [(&str, &str); 2] = [("Interval", "role"), ("Interval", "relationship")];
/// Filled by the import from the rows of a pair.
const GATHERED: [&str; 3] = ["startDate", "endDate", "summary"];
/// What two people can share.
const NAMES: [&str; 9] = [
    "name",
    "alias",
    "firstName",
    "secondName",
    "middleName",
    "lastName",
    "fatherName",
    "motherName",
    "title",
];

/// The answer to `map_columns`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ColumnReply {
    pub rows_about: String,
    pub splits: Vec<Split>,
    pub things: Vec<ThingReply>,
    pub unsure: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Split {
    pub column: String,
    pub mark: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ThingReply {
    pub is: String,
    pub key: String,
    pub props: Vec<PropReply>,
    pub rows_as_one: bool,
    pub rows_date: String,
    pub same_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PropReply {
    pub columns: Vec<String>,
    pub prop: String,
    pub text: String,
    pub thing: String,
    pub with: String,
}

fn object(properties: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = properties.iter().map(|(name, _)| *name).collect();
    let map: Map<String, Value> = properties.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
    json!({"type": "object", "properties": map, "required": names, "additionalProperties": false})
}

fn string(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn list(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

impl StructuredOutput for ColumnReply {
    const NAME: &'static str = "ColumnReply";

    fn json_schema() -> Value {
        let column = || string("A column's number, such as C3");
        object(&[
            ("rows_about", string("What one row of the table is, one sentence")),
            (
                "splits",
                list(object(&[("column", column()), ("mark", string("What stands between the values"))])),
            ),
            (
                "things",
                list(object(&[
                    ("is", string("One of the types")),
                    ("key", string("A short name, unique in this answer")),
                    (
                        "props",
                        list(object(&[
                            ("columns", list(column())),
                            ("prop", string("A property of the type")),
                            ("text", string("Words that hold for every row, or empty")),
                            ("thing", string("The key of another thing, or empty")),
                            ("with", string("What goes between several columns, or empty")),
                        ])),
                    ),
                    (
                        "rows_as_one",
                        json!({"type": "boolean", "description": "All rows about one pair are one link"}),
                    ),
                    ("rows_date", string("The column with the date of a row, or empty")),
                    ("same_by", list(column())),
                ])),
            ),
            ("unsure", list(string("A decision the investigator should check"))),
        ])
    }
}

/// The answer after the checks.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The mapping; None when nothing of it stands.
    pub mapping: Option<Value>,
    pub rows_about: String,
    pub unsure: Vec<String>,
    pub dropped: Vec<String>,
}

fn clip(text: &str, max: usize) -> &str {
    pystr::prefix(pystr::strip(text), max)
}

/// One line for the operator.
fn sentence(text: &str) -> String {
    clip(&pystr::collapse_space(text), MAX_SENTENCE).to_owned()
}

/// A key as a mapping takes it.
fn key(text: &str) -> Option<String> {
    let kept: String =
        text.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-') { c } else { ' ' }).collect();
    let kept = clip(&pystr::collapse_space(&kept), 40).trim_end().to_owned();
    (!kept.is_empty()).then_some(kept)
}

/// Where a value comes from, once it is checked.
#[derive(Debug, Clone, PartialEq)]
enum From {
    Columns(Vec<String>, String),
    Text(String),
    Thing(String),
}

impl From {
    fn json(&self) -> Value {
        match self {
            Self::Columns(columns, _) if columns.len() == 1 => json!({"column": columns[0]}),
            Self::Columns(columns, with) => json!({"joined": {"columns": columns, "with": with}}),
            Self::Text(text) => json!({"text": text}),
            Self::Thing(key) => json!({"thing": key}),
        }
    }
}

struct Thing<'a> {
    key: String,
    schema: &'static Schema,
    said: &'a ThingReply,
    props: BTreeMap<String, Vec<From>>,
    same_by: Vec<String>,
}

impl Thing<'_> {
    /// What is missing for it to be loaded.
    fn lacks(&self) -> Option<String> {
        if let Some(ends) = ends(self.schema) {
            let lost = ends.into_iter().find(|end| !self.props.contains_key(*end));
            return lost.map(|end| format!("has no {end}"));
        }
        let from_row = self.props.values().flatten().any(|from| matches!(from, From::Columns(..)));
        (!from_row).then(|| "takes nothing from the table".to_owned())
    }
}

struct Check<'a> {
    names: &'a [String],
    dropped: Vec<String>,
}

impl Check<'_> {
    fn drop(&mut self, of: &str, why: impl AsRef<str>) {
        if self.dropped.len() < MAX_NOTES {
            self.dropped.push(sentence(&format!("{of}: {}", why.as_ref())));
        }
    }

    /// The name of the column the model calls `C3`.
    fn column(&self, reference: &str) -> Option<String> {
        let text = pystr::strip_chars(pystr::strip(reference), "[]");
        let number = text.strip_prefix(['C', 'c'])?.parse::<usize>().ok()?;
        self.names.get(number.checked_sub(1)?).cloned()
    }

    fn columns(&self, references: &[String]) -> Result<Vec<String>, String> {
        let find = |r: &String| {
            self.column(r).ok_or_else(|| format!("the table has no column {}", pystr::repr(clip(r, 40))))
        };
        references.iter().map(find).collect()
    }

    fn from(&self, schema: &Schema, prop: &Property, said: &PropReply) -> Result<From, String> {
        let (text, thing) = (pystr::strip(&said.text), pystr::strip(&said.thing));
        let filled = [!said.columns.is_empty(), !text.is_empty(), !thing.is_empty()];
        if filled.iter().filter(|f| **f).count() != 1 {
            return Err("it doesn't say plainly where the value comes from".to_owned());
        }
        if (prop.prop_type == PropertyType::Entity) == thing.is_empty() {
            let wrong = if thing.is_empty() { "names another thing" } else { "holds a value" };
            return Err(format!("this property {wrong}"));
        }
        if !thing.is_empty() {
            return key(thing).map(From::Thing).ok_or_else(|| "there is no such thing".to_owned());
        }
        if !text.is_empty() {
            let may = TEXT_FILLS.iter().any(|(kind, name)| schema.is_a(kind) && prop.name == *name)
                || (schema.is_a("UserAccount") && prop.name == "service");
            if !may {
                return Err("only the kind of a link can be the same words on every row".to_owned());
            }
            if pystr::len(text) > MAX_TEXT || text.chars().any(char::is_control) {
                return Err("the words are too long".to_owned());
            }
            return Ok(From::Text(text.to_owned()));
        }
        let columns = self.columns(&said.columns)?;
        let with = if said.with.is_empty() { " " } else { said.with.as_str() };
        Ok(From::Columns(columns, pystr::prefix(with, MAX_MARK).to_owned()))
    }

    fn props(&mut self, thing: &mut Thing<'_>) {
        for said in &thing.said.props {
            let name = clip(&said.prop, 60);
            let of = format!("{} ({name})", thing.key);
            let Some(prop) = thing.schema.get(name).filter(|prop| !prop.stub) else {
                self.drop(&of, format!("a {} has no such property", thing.schema.name));
                continue;
            };
            match self.from(thing.schema, prop, said) {
                Ok(from) => {
                    let all = thing.props.entry(prop.name.clone()).or_default();
                    // A link has one thing at each end.
                    let end = ends(thing.schema).is_some_and(|ends| ends.contains(&prop.name.as_str()));
                    if end && !all.is_empty() {
                        self.drop(&of, "a link has one thing at each end");
                    } else if !all.contains(&from) {
                        all.push(from);
                    }
                }
                Err(why) => self.drop(&of, why),
            }
        }
    }

    fn same_by(&mut self, thing: &mut Thing<'_>) {
        let mut columns = Vec::new();
        for reference in &thing.said.same_by {
            match self.columns(std::slice::from_ref(reference)) {
                Ok(found) if !columns.contains(&found[0]) => columns.extend(found),
                Ok(_) => {}
                Err(why) => return self.drop(&format!("{} (what tells it apart)", thing.key), why),
            }
        }
        // By a name alone, two people who share it would become one.
        let only_a_name = |column: &String| {
            let mut fills = thing.props.iter().filter(|(_, froms)| {
                froms.iter().any(|from| matches!(from, From::Columns(columns, _) if columns.contains(column)))
            });
            fills.clone().next().is_some() && fills.all(|(name, _)| NAMES.contains(&name.as_str()))
        };
        if thing.schema.is_a("Person") && !columns.is_empty() && columns.iter().all(only_a_name) {
            self.drop(&thing.key, "a person isn't told by a name alone, so each row has its own");
            columns.clear();
        }
        thing.same_by = columns;
    }

    /// References to things that are there and of a type the property takes, until nothing more falls.
    fn settle(&mut self, things: &mut Vec<Thing<'_>>) {
        loop {
            let schemata: BTreeMap<String, &'static Schema> =
                things.iter().map(|thing| (thing.key.clone(), thing.schema)).collect();
            for thing in things.iter_mut() {
                let (key, schema) = (thing.key.clone(), thing.schema);
                for (name, froms) in &mut thing.props {
                    let range = schema.get(name).and_then(|p| p.range.as_deref()).unwrap_or("Thing");
                    froms.retain(|from| {
                        let From::Thing(to) = from else { return true };
                        let why = match schemata.get(to) {
                            _ if *to == key => "is the thing itself".to_owned(),
                            None => format!("there is no \"{to}\""),
                            Some(found) if ends(found).is_some() => format!("\"{to}\" is a link"),
                            Some(found) if !found.is_a(range) => format!("a {} is no {range}", found.name),
                            Some(_) => return true,
                        };
                        self.drop(&format!("{key} ({name})"), why);
                        false
                    });
                }
                thing.props.retain(|_, froms| !froms.is_empty());
            }
            let before = things.len();
            things.retain(|thing| match thing.lacks() {
                Some(why) => {
                    self.drop(&thing.key, format!("left out, it {why}"));
                    false
                }
                None => true,
            });
            if things.len() == before {
                return;
            }
        }
    }

    /// A thing as the mapping holds it.
    fn finish(&mut self, thing: &mut Thing<'_>) -> Value {
        let said = thing.said;
        let mut gather = Value::Null;
        let is_link = ends(thing.schema).is_some();
        if said.rows_as_one && is_link && thing.schema.is_a("Interval") {
            let date = pystr::strip(&said.rows_date);
            let found = self.column(date);
            if found.is_none() && !date.is_empty() {
                self.drop(&format!("{} (date)", thing.key), "the table has no such column");
            }
            thing.props.retain(|name, _| !GATHERED.contains(&name.as_str()));
            gather = json!({"date": found});
        }
        // A link is told by its row, or by its two ends.
        let same_by = if is_link { Vec::new() } else { std::mem::take(&mut thing.same_by) };
        let props: BTreeMap<&String, Vec<Value>> =
            thing.props.iter().map(|(name, froms)| (name, froms.iter().map(From::json).collect())).collect();
        json!({"key": thing.key, "schema": thing.schema.name, "same_by": same_by, "props": props, "gather": gather})
    }
}

/// Checks the answer against the FollowTheMoney model and the columns there are (`names`, in the order
/// the model saw them). What doesn't fit is left out and named, and the rest stands.
pub fn read(reply: &ColumnReply, names: &[String]) -> Reading {
    let mut check = Check { names, dropped: Vec::new() };
    let mut keys = HashSet::new();
    let mut things: Vec<Thing<'_>> = Vec::new();
    for said in &reply.things {
        let name = sentence(&said.key);
        let schema = model().get(pystr::strip(&said.is)).filter(|schema| !schema.is_abstract);
        let why = match (key(&said.key), schema) {
            (_, None) => format!("there is no type {}", pystr::repr(clip(&said.is, 60))),
            (None, _) => "it has no name".to_owned(),
            _ if things.len() == MAX_THINGS => format!("more than {MAX_THINGS} things"),
            (Some(key), Some(_)) if !keys.insert(key.clone()) => "another thing has this name".to_owned(),
            (Some(key), Some(schema)) => {
                things.push(Thing { key, schema, said, props: BTreeMap::new(), same_by: Vec::new() });
                continue;
            }
        };
        check.drop(if name.is_empty() { "A thing" } else { &name }, why);
    }
    for thing in &mut things {
        check.props(thing);
        check.same_by(thing);
    }
    check.settle(&mut things);
    let mut columns = Map::new();
    for split in &reply.splits {
        let mark = &split.mark;
        match check.column(&split.column) {
            Some(name) if !mark.is_empty() && pystr::len(mark) <= MAX_MARK => {
                columns.insert(name, json!({"split": mark}));
            }
            _ => check.drop("Several values in a cell", "the column or the mark is missing"),
        }
    }
    let things: Vec<Value> = things.iter_mut().map(|thing| check.finish(thing)).collect();
    Reading {
        mapping: (!things.is_empty()).then(|| json!({"things": things, "columns": columns, "blanks": null})),
        rows_about: sentence(&reply.rows_about),
        unsure: reply.unsure.iter().map(|s| sentence(s)).filter(|s| !s.is_empty()).take(MAX_NOTES).collect(),
        dropped: check.dropped,
    }
}
