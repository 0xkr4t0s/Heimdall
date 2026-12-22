//! Reading an entity stream's text, without a database.

use heimdall_ftm::Schema;
use heimdall_ftm::props::get_schema;
use serde_json::Value;

use crate::error::{GraphError, Result};
use crate::imports::{Batch, Place};
use crate::pytext::{prefix, repr, strip};

/// The largest file an import reads.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// One line's entity: its id in the file, its schema and its values as text.
struct Line {
    id: String,
    schema: &'static Schema,
    props: Vec<(String, Vec<String>)>,
}

/// Read a file of JSON lines, one entity a line. Lines with the same id are one entity, under the
/// more specific of their schemata. A line that isn't an entity is reported and passed over; a file
/// without a single entity, or with more than an import takes, is refused.
pub fn read(data: &[u8]) -> Result<Batch> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let mut out = Batch::new();
    for (at, line) in (1..).zip(data.split(|&b| b == b'\n')) {
        let (place, line) = (Place::line(at), line.trim_ascii());
        if line.is_empty() {
            continue;
        }
        out.count_line();
        match read_line(&place, line, &mut out) {
            Some(Line { id, schema, props }) => out.add(id, schema, &place, props)?,
            None => out.skip_line(),
        }
    }
    match out.why_empty() {
        Some(why) => {
            Err(GraphError::new(422, format!("no FollowTheMoney entities in this file ({why})")))
        }
        None => Ok(out),
    }
}

fn read_line(at: &Place, line: &[u8], out: &mut Batch) -> Option<Line> {
    let mut object = match serde_json::from_slice(line) {
        Ok(Value::Object(object)) => object,
        Ok(_) => {
            out.report(at, None, "not a JSON object");
            return None;
        }
        // serde_json counts lines from the start of this one, so only its column says anything.
        Err(err) => {
            out.report(at, None, format!("not JSON (column {})", err.column()));
            return None;
        }
    };
    let id = match object.get("id") {
        Some(Value::String(id)) => strip(id).to_owned(),
        Some(Value::Number(id)) => id.to_string(),
        _ => String::new(),
    };
    if id.is_empty() {
        out.report(at, None, "the entity has no id");
        return None;
    }
    let Some(Value::String(schema)) = object.get("schema") else {
        out.report(at, Some(&id), "the entity has no schema");
        return None;
    };
    let schema = match get_schema(prefix(schema, 200)) {
        Ok(schema) => schema,
        Err(err) => {
            out.report(at, Some(&id), err.to_string());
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
                    out.report(at, Some(&id), format!("{}: {message}", prefix(&prop, 200)));
                });
                if !texts.is_empty() {
                    props.push((prop, texts));
                }
            }
        }
        Some(_) => {
            out.report(at, Some(&id), "properties is not a JSON object");
            return None;
        }
    }
    Some(Line { id, schema, props })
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
