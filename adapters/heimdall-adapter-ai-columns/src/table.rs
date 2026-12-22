//! The table as the model sees it: its columns as `C1`, `C2`, ... and some of its first rows, each as
//! one line of JSON, so that nothing in a cell can pass for the end of the table.

use heimdall_adapter_sdk::pystr;
use serde::Serialize;
use serde_json::{Value, json};

use crate::ColumnsInput;

/// Characters shown of a cell or an example.
const CELL: usize = 120;
/// Characters shown of a column's name.
const NAME: usize = 200;

/// Text the prompt takes: the columns, and rows with their cells in the columns' order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub columns: String,
    pub rows: String,
    /// Rows shown.
    pub count: usize,
}

/// One line of JSON without `<`, which could close the block it stands in.
fn line(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default().replace('<', "\\u003c")
}

fn columns(input: &ColumnsInput, examples: usize) -> String {
    let lines = input.columns.iter().enumerate().map(|(n, column)| {
        let shown: Vec<&str> =
            column.examples.iter().take(examples).map(|text| pystr::prefix(text, CELL)).collect();
        line(&json!([
            format!("C{}", n + 1),
            {
                "name": pystr::prefix(&column.name, NAME),
                "looks_like": column.looks,
                "rows_with_a_value": column.filled,
                "examples": shown,
            }
        ]))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The table within `room` characters: rows go first, then examples. None when even the names of the
/// columns are too many.
pub fn shown(input: &ColumnsInput, room: usize) -> Option<Shown> {
    let columns = [5, 2, 1].into_iter().map(|n| columns(input, n)).find(|text| pystr::len(text) <= room)?;
    let mut left = room - pystr::len(&columns);
    let mut rows = Vec::new();
    for row in &input.rows {
        let cells: Vec<Value> = row
            .iter()
            .map(|cell| cell.as_deref().map_or(Value::Null, |c| pystr::prefix(c, CELL).into()))
            .collect();
        let row = line(&cells);
        let Some(rest) = left.checked_sub(pystr::len(&row) + 1) else { break };
        left = rest;
        rows.push(row);
    }
    Some(Shown { columns, count: rows.len(), rows: rows.join("\n") })
}
