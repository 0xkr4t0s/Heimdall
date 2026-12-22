//! What a table's columns mean, as data (GRAPH-009): the things each row speaks of, which column is
//! which of their properties, and which columns make a thing on two rows the same thing. A mapping
//! names columns by their header, so it fits any file with the same ones.

use std::collections::{BTreeMap, BTreeSet};

use heimdall_ftm::props::get_schema;
use heimdall_ftm::{Property, PropertyType, Schema};
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use serde::{Deserialize, Serialize};

use crate::value::{Dates, Decimal};

/// Things one row can speak of.
pub const MAX_THINGS: usize = 20;
const MAX_TEXT: usize = 1_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub things: Vec<Thing>,
    /// How columns are written, where that was corrected or can't be worked out.
    #[serde(default)]
    pub columns: BTreeMap<String, ColumnRead>,
    /// What stands for "nothing" in a cell; `None` for [`BLANKS`].
    #[serde(default)]
    pub blanks: Option<Vec<String>>,
}

/// One thing a row speaks of: an entity, or a link between two others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Thing {
    /// What the mapping calls it.
    pub key: String,
    /// Its FollowTheMoney type.
    pub schema: String,
    /// The columns that make it the same thing wherever they hold the same. None: each row has its own.
    #[serde(default)]
    pub same_by: Vec<String>,
    pub props: BTreeMap<String, Vec<ValueFrom>>,
    /// For a link: all rows about one pair become one link.
    #[serde(default)]
    pub gather: Option<Gather>,
}

/// Where a property's value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueFrom {
    Column(String),
    /// Several columns as one value, such as a first and a last name.
    Joined(Joined),
    /// The same on every row.
    Text(String),
    /// Another thing of the row, by its key.
    Thing(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Joined {
    pub columns: Vec<String>,
    /// What stands between them.
    #[serde(default = "space")]
    pub with: String,
}

fn space() -> String {
    " ".to_owned()
}

/// One link for each pair, which says how many rows there were and the first and last date.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gather {
    /// The column with the date of a row.
    #[serde(default)]
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnRead {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dates: Option<Dates>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal: Option<Decimal>,
    /// The country national phone numbers are dialled in, by its two letters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone_country: Option<String>,
    /// What stands between several values in one cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<String>,
}

/// What people and programs write for "nothing". A name such as `Null` or `None` isn't among them.
pub const BLANKS: [&str; 13] =
    ["-", "--", "–", "—", "?", "n/a", "N/A", "#N/A", "NULL", "null", "(null)", "NaN", "nan"];

/// The properties a gathered link fills by itself.
pub const GATHERED: [&str; 3] = ["startDate", "endDate", "summary"];

impl Mapping {
    pub fn is_blank(&self, text: &str) -> bool {
        is_blank(text, self.blanks.as_deref())
    }

    /// The columns it uses.
    pub fn used(&self) -> BTreeSet<&str> {
        let mut used = BTreeSet::new();
        for thing in &self.things {
            used.extend(thing.same_by.iter().map(String::as_str));
            used.extend(thing.gather.iter().filter_map(|gather| gather.date.as_deref()));
            for from in thing.props.values().flatten() {
                match from {
                    ValueFrom::Column(name) => drop(used.insert(name)),
                    ValueFrom::Joined(joined) => used.extend(joined.columns.iter().map(String::as_str)),
                    ValueFrom::Text(_) | ValueFrom::Thing(_) => {}
                }
            }
        }
        used
    }

    /// Everything that doesn't fit the model or a table with these columns, each with its place under
    /// `body.mapping`.
    pub fn check(&self, columns: &BTreeSet<String>) -> Vec<FieldError> {
        let mut errors = Errors::default();
        let known = |errors: &mut Errors, at: &[LocPart], name: &str| {
            if !columns.contains(name) {
                errors.add(at, format!("the table has no column \"{name}\""));
            }
        };
        if self.things.is_empty() {
            errors.add(&["things".into()], "say what the rows are about");
        }
        if self.things.len() > MAX_THINGS {
            errors.add(&["things".into()], format!("at most {MAX_THINGS}"));
        }
        let mut schemata: BTreeMap<&str, &'static Schema> = BTreeMap::new();
        let mut keys = BTreeSet::new();
        for (n, thing) in self.things.iter().enumerate() {
            let at = |part: &str| vec!["things".into(), n.into(), part.into()];
            let plain = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-');
            if thing.key.trim().is_empty() || thing.key.chars().count() > 40 || !thing.key.chars().all(plain)
            {
                errors.add(&at("key"), "from 1 to 40 letters, digits, spaces and dashes");
            } else if !keys.insert(thing.key.as_str()) {
                errors.add(&at("key"), format!("there is another \"{}\"", thing.key));
            }
            match get_schema(&thing.schema) {
                Ok(schema) => drop(schemata.insert(&thing.key, schema)),
                Err(error) => errors.add(&at("schema"), error.to_string()),
            }
        }
        for (n, thing) in self.things.iter().enumerate() {
            let at = |parts: &[&str]| -> Vec<LocPart> {
                let place = ["things".into(), n.into()].into_iter();
                place.chain(parts.iter().map(|part| LocPart::from(*part))).collect()
            };
            for name in &thing.same_by {
                known(&mut errors, &at(&["same_by"]), name);
            }
            let Some(schema) = schemata.get(thing.key.as_str()).copied() else { continue };
            for (name, froms) in &thing.props {
                let place = at(&["props", name]);
                let prop = match schema.get(name) {
                    Some(prop) if !prop.stub => prop,
                    _ => {
                        errors.add(&place, format!("{} has no property {name}", schema.name));
                        continue;
                    }
                };
                if froms.is_empty() {
                    errors.add(&place, "say where the value comes from");
                }
                for from in froms {
                    self.check_from(&mut errors, &place, thing, prop, from, &schemata, &known);
                }
            }
            let of_row = |from: &ValueFrom| matches!(from, ValueFrom::Column(_) | ValueFrom::Joined(_));
            if let Some((source, target)) = ends(schema) {
                for end in [source, target] {
                    let there =
                        thing.props.get(end).into_iter().flatten().any(|f| matches!(f, ValueFrom::Thing(_)));
                    if !there {
                        errors.add(&at(&["props"]), format!("a {} needs its {end}", schema.name));
                    }
                }
            } else if !thing.props.values().flatten().any(of_row) {
                errors.add(&at(&["props"]), "take at least one value from a column");
            }
            if let Some(gather) = &thing.gather {
                let place = at(&["gather"]);
                if ends(schema).is_none() || !schema.is_a("Interval") {
                    errors.add(&place, "only a link between two things can stand for many rows");
                }
                if !thing.same_by.is_empty() {
                    errors.add(&at(&["same_by"]), "one link for each pair is told by its two ends");
                }
                for name in GATHERED.iter().filter(|name| thing.props.contains_key(**name)) {
                    errors.add(&at(&["props", name]), "is filled from the rows of the pair");
                }
                if let Some(name) = &gather.date {
                    known(&mut errors, &at(&["gather", "date"]), name);
                }
            }
        }
        for (name, read) in &self.columns {
            // A column the table doesn't have is no mistake: a saved mapping may say more than it needs.
            let place = |part: &str| vec!["columns".into(), name.as_str().into(), part.into()];
            if let Some(country) = &read.phone_country
                && !heimdall_ftm::phone::is_region(&country.to_uppercase())
            {
                errors.add(&place("phone_country"), "a country by its two letters, such as gb");
            }
            if read.split.as_ref().is_some_and(|mark| mark.is_empty() || mark.chars().count() > 10) {
                errors.add(&place("split"), "from 1 to 10 characters");
            }
        }
        if self.blanks.as_ref().is_some_and(|b| b.len() > 100 || b.iter().any(|w| w.chars().count() > 100)) {
            errors.add(&["blanks".into()], "at most 100 words of up to 100 characters");
        }
        errors.0
    }

    #[allow(clippy::too_many_arguments)]
    fn check_from(
        &self,
        errors: &mut Errors,
        at: &[LocPart],
        thing: &Thing,
        prop: &Property,
        from: &ValueFrom,
        schemata: &BTreeMap<&str, &'static Schema>,
        known: &dyn Fn(&mut Errors, &[LocPart], &str),
    ) {
        let names_a_thing = prop.prop_type == PropertyType::Entity;
        match from {
            ValueFrom::Thing(_) if !names_a_thing => errors.add(at, "holds a value, not another thing"),
            ValueFrom::Thing(key) if *key == thing.key => errors.add(at, "is the thing itself"),
            ValueFrom::Thing(key) => match schemata.get(key.as_str()) {
                None if self.things.iter().any(|t| t.key == *key) => {}
                None => errors.add(at, format!("there is no \"{key}\" among the things")),
                Some(schema) if ends(schema).is_some() => {
                    errors.add(at, format!("\"{key}\" is a link; name one of its ends"));
                }
                Some(schema) => {
                    let range = prop.range.as_deref().unwrap_or("Thing");
                    if !schema.is_a(range) {
                        errors.add(at, format!("has to be a {range}, and a {} is none", schema.name));
                    }
                }
            },
            _ if names_a_thing => errors.add(at, "names another thing of the row, not a value"),
            ValueFrom::Column(name) => known(errors, at, name),
            ValueFrom::Joined(joined) => {
                if joined.columns.is_empty() || joined.with.chars().count() > 10 {
                    errors.add(at, "at least one column, and up to 10 characters between them");
                }
                joined.columns.iter().for_each(|name| known(errors, at, name));
            }
            ValueFrom::Text(text) => {
                let fits = prop.prop_type == PropertyType::Phone || prop.prop_type.clean(text).is_some();
                if !fits || text.chars().count() > MAX_TEXT {
                    errors.add(at, format!("not a valid {}", prop.prop_type));
                }
            }
        }
    }
}

pub fn is_blank(text: &str, blanks: Option<&[String]>) -> bool {
    let text = text.trim();
    text.is_empty()
        || match blanks {
            Some(blanks) => blanks.iter().any(|blank| blank.trim() == text),
            None => BLANKS.contains(&text),
        }
}

/// The two ends of a link's type.
pub fn ends(schema: &'static Schema) -> Option<(&'static str, &'static str)> {
    if !schema.edge {
        return None;
    }
    Some((schema.edge_source.as_deref()?, schema.edge_target.as_deref()?))
}

#[derive(Default)]
struct Errors(Vec<FieldError>);

impl Errors {
    fn add(&mut self, at: &[LocPart], message: impl Into<String>) {
        let place = ["body".into(), "mapping".into()].into_iter();
        self.0.push(FieldError { loc: place.chain(at.iter().cloned()).collect(), msg: message.into() });
    }
}
