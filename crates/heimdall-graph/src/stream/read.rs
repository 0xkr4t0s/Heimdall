//! Reading an entity stream's text, without a database.

use std::collections::HashMap;

use heimdall_ftm::props::get_schema;
use heimdall_ftm::{Schema, model};
use serde::Serialize;
use serde_json::Value;

use crate::error::{GraphError, Result};
use crate::pytext::{prefix, repr, strip};

/// The largest file an import reads.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// The most entities one import takes: it is one transaction, and the case waits for it.
pub const MAX_ENTITIES: usize = 5_000;
/// The most property values one import takes.
pub const MAX_VALUES: usize = 50_000;
/// Problems reported one by one; the rest are only counted.
const MAX_PROBLEMS: usize = 200;

/// Something in the file that wasn't imported, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportProblem {
    /// Counted from 1. For an entity spread over several lines, its first.
    pub line: usize,
    /// The entity's id in the file, when the line has one.
    pub entity: Option<String>,
    pub message: String,
}

/// The first `MAX_PROBLEMS` problems, and how many there were.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Problems {
    pub listed: Vec<ImportProblem>,
    pub total: usize,
}

impl Problems {
    pub fn add(&mut self, line: usize, entity: Option<&str>, message: impl Into<String>) {
        self.total += 1;
        if self.listed.len() < MAX_PROBLEMS {
            self.listed.push(ImportProblem {
                line,
                entity: entity.map(|id| prefix(id, 200).to_owned()),
                message: message.into(),
            });
        }
    }
}

/// An entity of the file: every line with its id taken together.
#[derive(Debug, Clone)]
pub(super) struct FileEntity {
    pub id: String,
    pub line: usize,
    pub schema: &'static Schema,
    /// Values as text, not yet cleaned.
    pub props: Vec<(String, Vec<String>)>,
}

/// A stream as read.
#[derive(Debug, Clone, Default)]
pub struct Stream {
    pub(super) entities: Vec<FileEntity>,
    /// Lines that hold something.
    pub(super) lines: usize,
    /// Lines that couldn't be read as an entity.
    pub(super) skipped: usize,
    pub(super) problems: Problems,
}

/// Read a file of JSON lines, one entity a line. Lines with the same id are one entity, under the
/// more specific of their schemata. A line that isn't an entity is reported and passed over; a file
/// without a single entity, or with more than an import takes, is refused.
pub fn read(data: &[u8]) -> Result<Stream> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let mut out = Stream::default();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut values = 0;
    for (at, line) in data.split(|&b| b == b'\n').enumerate() {
        let (at, line) = (at + 1, line.trim_ascii());
        if line.is_empty() {
            continue;
        }
        out.lines += 1;
        let Some(entity) = read_line(at, line, &mut out.problems) else {
            out.skipped += 1;
            continue;
        };
        values += entity.props.iter().map(|(_, v)| v.len()).sum::<usize>();
        if values > MAX_VALUES {
            return Err(too_large(format!("{MAX_VALUES} property values")));
        }
        let Some(&known) = index.get(&entity.id) else {
            if out.entities.len() == MAX_ENTITIES {
                return Err(too_large(format!("{MAX_ENTITIES} entities")));
            }
            index.insert(entity.id.clone(), out.entities.len());
            out.entities.push(entity);
            continue;
        };
        let first = &mut out.entities[known];
        let Ok(schema) = model().common_schema(&first.schema.name, &entity.schema.name) else {
            let message =
                format!("a {} here and a {} on line {}", entity.schema.name, first.schema.name, first.line);
            out.problems.add(at, Some(&entity.id), message);
            out.skipped += 1;
            continue;
        };
        first.schema = schema;
        for (prop, more) in entity.props {
            match first.props.iter_mut().find(|(p, _)| *p == prop) {
                Some((_, values)) => values.extend(more),
                None => first.props.push((prop, more)),
            }
        }
    }
    if out.entities.is_empty() {
        let why = out
            .problems
            .listed
            .first()
            .map_or_else(|| "the file is empty".to_owned(), |p| format!("line {}: {}", p.line, p.message));
        return Err(GraphError::new(422, format!("no FollowTheMoney entities in this file ({why})")));
    }
    Ok(out)
}

fn too_large(what: String) -> GraphError {
    GraphError::new(
        413,
        format!("the file holds more than {what}; import it in parts, all with the same source"),
    )
}

fn read_line(at: usize, line: &[u8], problems: &mut Problems) -> Option<FileEntity> {
    let mut object = match serde_json::from_slice(line) {
        Ok(Value::Object(object)) => object,
        Ok(_) => {
            problems.add(at, None, "not a JSON object");
            return None;
        }
        // serde_json counts lines from the start of this one, so only its column says anything.
        Err(err) => {
            problems.add(at, None, format!("not JSON (column {})", err.column()));
            return None;
        }
    };
    let id = match object.get("id") {
        Some(Value::String(id)) => strip(id).to_owned(),
        Some(Value::Number(id)) => id.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        problems.add(at, None, "the entity has no id");
        return None;
    }
    let Some(Value::String(schema)) = object.get("schema") else {
        problems.add(at, Some(&id), "the entity has no schema");
        return None;
    };
    let schema = match get_schema(prefix(schema, 200)) {
        Ok(schema) => schema,
        Err(err) => {
            problems.add(at, Some(&id), err.to_string());
            return None;
        }
    };
    let mut props = Vec::new();
    match object.remove("properties") {
        None | Some(Value::Null) => {}
        Some(Value::Object(properties)) => {
            for (prop, value) in properties {
                let mut texts = Vec::new();
                flatten(&value, &mut texts, &mut |message| {
                    problems.add(at, Some(&id), format!("{}: {message}", prefix(&prop, 200)));
                });
                if !texts.is_empty() {
                    props.push((prop, texts));
                }
            }
        }
        Some(_) => {
            problems.add(at, Some(&id), "properties is not a JSON object");
            return None;
        }
    }
    Some(FileEntity { id, line: at, schema, props })
}

/// A property's values as text, as `followthemoney.value.string_list` reads them: one value or a
/// list, nested lists taken flat, and an entity in place of its id read as its id.
fn flatten(value: &Value, out: &mut Vec<String>, report: &mut impl FnMut(String)) {
    match value {
        Value::Null => {}
        Value::String(text) => out.push(text.clone()),
        Value::Bool(flag) => out.push(flag.to_string()),
        // Digits beyond 64 bits were already rounded to a float when the JSON was read.
        Value::Number(number) if number.as_f64().is_some_and(|f| number.is_f64() && f.abs() >= 1e15) => {
            report(format!("a number too large to read exactly ({number}); write it as text"));
        }
        Value::Number(number) => out.push(number.to_string()),
        Value::Array(items) => items.iter().for_each(|item| flatten(item, out, report)),
        Value::Object(entity) => match entity.get("id") {
            Some(id @ (Value::String(_) | Value::Number(_))) => flatten(id, out, report),
            _ => report(format!("not a value: {}", repr(prefix(&value.to_string(), 80)))),
        },
    }
}
