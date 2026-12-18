//! Turning an emitted `props` mapping into statement values (03 §1, §3, §5). Pure, no I/O. Port
//! of `heimdall.graph.props`.
//!
//! Every value is cleaned by its FtM property type (dates to ISO prefixes, emails, countries, ...)
//! and a value FtM can't clean is an [`InvalidProps`] instead of being dropped, so an adapter
//! learns about a bad parse in its own tests. Each value also gets `value_norm`, the pivot form
//! "all entities with this email" looks up: the 03 §3 rule for its type or property, otherwise
//! case-folded with whitespace collapsed. Long text (`text`, `html`, `json`) and values over
//! [`PIVOT_MAX`] characters aren't pivots and get no `value_norm`, which keeps the pivot indexes
//! small.

use std::collections::{BTreeSet, HashSet};

use heimdall_core::canonical::py_float_repr;
use serde_json::Value;

use crate::model::{Property, Schema, model};
use crate::names::pick_name;
use crate::normalize::{self as n, NormalizationError};
use crate::pystr::{self, repr, strip};
use crate::types::PropertyType;

pub const PIVOT_MAX: usize = 1000;
/// Property types whose values are never pivots.
pub const NOT_PIVOTS: [PropertyType; 3] = [PropertyType::Text, PropertyType::Html, PropertyType::Json];
/// FollowTheMoney stops adding `text` and `html` values to an entity past this many characters.
const PROP_VALUE_MAX: usize = 30 * 1024 * 1024;

/// The schema or a property name or value can't be stored. The message names the culprit.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidProps(pub String);

/// The properties of an entity as emitted: each name once, in the order first given, with its
/// values as text. This is the Python `props` mapping; a value given as a number or a boolean is
/// held as the text Python's `str()` makes of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Props {
    entries: Vec<(String, Vec<String>)>,
}

impl Props {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the values of a property. Setting a name again replaces its values and keeps its
    /// place, as assigning to a key of a Python `dict` does.
    pub fn set<V: Into<String>>(
        &mut self,
        name: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> &mut Self {
        let (name, values) = (name.into(), values.into_iter().map(Into::into).collect());
        match self.entries.iter_mut().find(|(existing, _)| *existing == name) {
            Some(entry) => entry.1 = values,
            None => self.entries.push((name, values)),
        }
        self
    }

    /// Sets a property from a JSON value: text, a number, a boolean, or a list of those. `null`
    /// is no value. Anything nested deeper is kept as its JSON text (Python holds its `repr`).
    pub fn set_json(&mut self, name: impl Into<String>, value: &Value) -> &mut Self {
        fn text(value: &Value) -> Option<String> {
            Some(match value {
                Value::Null => return None,
                Value::String(text) => text.clone(),
                Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
                Value::Number(number) if number.is_f64() => match number.as_f64() {
                    Some(float) if float.is_finite() => py_float_repr(float),
                    Some(float) if float.is_nan() => "nan".to_owned(),
                    Some(float) => if float > 0.0 { "inf" } else { "-inf" }.to_owned(),
                    None => number.to_string(),
                },
                other => other.to_string(),
            })
        }
        match value {
            Value::Array(items) => self.set(name, items.iter().filter_map(text)),
            single => self.set(name, text(single)),
        }
    }

    /// The values of a property; none when it isn't set.
    pub fn get(&self, name: &str) -> &[String] {
        self.entries.iter().find(|(existing, _)| existing == name).map_or(&[], |(_, values)| values)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.entries.iter().map(|(name, values)| (name.as_str(), values.as_slice()))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl<K: Into<String>, V: Into<String>, I: IntoIterator<Item = V>> FromIterator<(K, I)> for Props {
    fn from_iter<T: IntoIterator<Item = (K, I)>>(pairs: T) -> Self {
        let mut props = Self::new();
        for (name, values) in pairs {
            props.set(name, values);
        }
        props
    }
}

/// One cleaned value of one property. Two are equal when everything but `raw` is.
#[derive(Debug, Clone, Eq)]
pub struct CleanValue {
    pub prop: String,
    pub prop_type: PropertyType,
    pub value: String,
    pub value_norm: Option<String>,
    /// The value as given, before cleaning.
    pub raw: String,
}

impl PartialEq for CleanValue {
    fn eq(&self, other: &Self) -> bool {
        (&self.prop, self.prop_type, &self.value, &self.value_norm)
            == (&other.prop, other.prop_type, &other.value, &other.value_norm)
    }
}

fn folded(value: &str) -> String {
    pystr::casefold(&pystr::squash(value))
}

type Rule = fn(&str) -> Result<String, NormalizationError>;

fn canonical_url(value: &str) -> Result<String, NormalizationError> {
    Ok(n::canonical_url(value))
}

fn phone(value: &str) -> Result<String, NormalizationError> {
    n::phone(value, None)
}

// 03 §3 rules by property name (strong identifiers), then by FtM type.
const BY_TYPE: [(PropertyType, Rule); 4] = [
    (PropertyType::Email, n::email),
    (PropertyType::Url, canonical_url),
    (PropertyType::Ip, n::ip),
    (PropertyType::Phone, phone),
];
const BY_PROP: [(&str, Rule); 8] = [
    ("username", n::username_canonical),
    ("icao24", n::icao24),
    ("imoNumber", n::imo),
    ("mmsi", n::mmsi),
    ("leiCode", n::lei),
    ("onionAddress", n::onion),
    ("registrableDomain", n::domain),
    ("canonicalUrl", canonical_url),
];
const BY_SCHEMA_PROP: [((&str, &str), Rule); 2] =
    [(("HdDomain", "name"), n::domain), (("HdCertificate", "sha256"), n::sha256_hex)];

/// The pivot form of a cleaned value, or `None` when the value isn't a pivot.
pub fn value_norm(schema: &Schema, prop: &Property, value: &str) -> Option<String> {
    if NOT_PIVOTS.contains(&prop.prop_type) || prop.prop_type == PropertyType::Entity {
        return None;
    }
    let rule = BY_SCHEMA_PROP
        .iter()
        .find(|(key, _)| *key == (schema.name.as_str(), prop.name.as_str()))
        .map(|(_, rule)| rule)
        .or_else(|| BY_PROP.iter().find(|(name, _)| *name == prop.name).map(|(_, rule)| rule))
        .or_else(|| BY_TYPE.iter().find(|(prop_type, _)| *prop_type == prop.prop_type).map(|(_, rule)| rule));
    let normed = rule.and_then(|rule| rule(value).ok()).unwrap_or_else(|| folded(value));
    (pystr::len(&normed) <= PIVOT_MAX).then_some(normed)
}

/// A concrete schema of the Heimdall model; abstract ones (`Thing`, `Interval`) can't be emitted.
pub fn get_schema(name: &str) -> Result<&'static Schema, InvalidProps> {
    let schema = model().get(name).ok_or_else(|| InvalidProps(format!("no such schema: {name}")))?;
    if schema.is_abstract {
        return Err(InvalidProps(format!("{name} is abstract; emit one of its concrete schemata")));
    }
    Ok(schema)
}

/// Clean every value of `props` for `schema_name`. Blank values are skipped. Entity-typed values
/// (e.g. `Ownership.owner`) are entity IDs and are kept as given; the store checks they exist in
/// the case. Duplicates collapse to one value.
///
/// An unknown property or a value its type can't hold is an `InvalidProps`, unless `on_invalid`
/// is given: then it gets the message and the value is skipped (AI output, where a stray value
/// shouldn't sink the rest).
pub fn clean_props(
    schema_name: &str,
    props: &Props,
    mut on_invalid: Option<&mut dyn FnMut(String)>,
) -> Result<Vec<CleanValue>, InvalidProps> {
    let schema = get_schema(schema_name)?;
    let mut invalid = |message: String| match on_invalid.as_mut() {
        Some(report) => {
            report(message);
            Ok(())
        }
        None => Err(InvalidProps(message)),
    };

    // Countries first: a national phone number is read as dialled in the entity's country.
    let (first, rest): (Vec<_>, Vec<_>) = props.iter().partition(|(name, _)| *name == "country");
    let mut countries: BTreeSet<String> = BTreeSet::new();
    let mut seen: HashSet<(&str, String)> = HashSet::new();
    let mut out = Vec::new();
    for (name, raw) in first.into_iter().chain(rest) {
        let Some(prop) = schema.get(name) else {
            invalid(format!("{} has no property {}", schema.name, repr(name)))?;
            continue;
        };
        if prop.stub {
            invalid(format!("{}.{name} is a reverse property; emit it from the other side", schema.name))?;
            continue;
        }
        for text in raw.iter().map(|item| strip(item)).filter(|text| !text.is_empty()) {
            let mut cleaned = if prop.prop_type == PropertyType::Entity {
                Some(text.to_owned())
            } else {
                prop.prop_type.clean(text)
            };
            if cleaned.is_none() && prop.prop_type == PropertyType::Phone {
                // Python takes whichever country its set yields first; here it is the first in order.
                cleaned = n::phone(text, countries.first().map(String::as_str)).ok();
            }
            let Some(cleaned) = cleaned else {
                let shown = repr(pystr::prefix(text, 200));
                invalid(format!("{}.{name}: not a valid {}: {shown}", schema.name, prop.prop_type.name()))?;
                continue;
            };
            if prop.prop_type == PropertyType::Country && prop.matchable {
                countries.insert(cleaned.clone());
            }
            if seen.insert((name, cleaned.clone())) {
                let value_norm = value_norm(schema, prop, &cleaned);
                out.push(CleanValue {
                    prop: name.to_owned(),
                    prop_type: prop.prop_type,
                    value: cleaned,
                    value_norm,
                    raw: text.to_owned(),
                });
            }
        }
    }
    Ok(out)
}

/// FtM's caption for an entity holding these (prop, value) pairs: the first of the schema's
/// caption properties that has a value (of several names, the one `pick_name` picks), else the
/// schema's label. At most 500 characters. Properties the schema doesn't have are passed over.
pub fn caption<P: AsRef<str>, V: AsRef<str>>(
    schema_name: &str,
    values: &[(P, V)],
) -> Result<String, InvalidProps> {
    let schema =
        model().get(schema_name).ok_or_else(|| InvalidProps(format!("no such schema: {schema_name}")))?;
    // What the entity holds: each property's distinct values in the order added. FollowTheMoney
    // stops taking long text once the entity is full.
    let mut size = 0;
    let mut held: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, value) in values {
        let (name, value) = (name.as_ref(), value.as_ref());
        let Some(prop) = schema.get(name).filter(|prop| !prop.stub) else { continue };
        if value.is_empty() {
            continue;
        }
        let length = pystr::len(value);
        if matches!(prop.prop_type, PropertyType::Text | PropertyType::Html) && size + length > PROP_VALUE_MAX
        {
            continue;
        }
        size += length;
        match held.iter_mut().find(|(existing, _)| *existing == name) {
            Some((_, list)) if list.contains(&value) => {}
            Some((_, list)) => list.push(value),
            None => held.push((name, vec![value])),
        }
    }
    let picked = schema.caption.iter().find_map(|name| {
        let prop = schema.get(name)?;
        let values = held.iter().find(|(existing, _)| existing == name).map(|(_, values)| values)?;
        if prop.prop_type == PropertyType::Name && values.len() > 1 {
            return pick_name(values);
        }
        values.first().map(|value| (*value).to_owned())
    });
    Ok(pystr::prefix(picked.as_deref().unwrap_or(&schema.label), 500).to_owned())
}

/// Every `value_norm` a raw search value could have been stored as: folded, and each 03 §3 rule
/// that accepts it (`Foo@Example.com` → `foo@example.com`, `@JohnDoe` → `johndoe`).
pub fn pivot_forms(value: &str) -> Vec<String> {
    let raw = strip(value);
    if raw.is_empty() {
        return Vec::new();
    }
    let mut forms = BTreeSet::from([folded(raw)]);
    let rules = BY_TYPE.iter().map(|(_, rule)| rule).chain(BY_PROP.iter().map(|(_, rule)| rule));
    for rule in rules.chain(BY_SCHEMA_PROP.iter().map(|(_, rule)| rule)) {
        forms.extend(rule(raw).ok());
    }
    forms.into_iter().filter(|form| !form.is_empty() && pystr::len(form) <= PIVOT_MAX).collect()
}
