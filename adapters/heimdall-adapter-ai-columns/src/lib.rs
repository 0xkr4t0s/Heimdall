//! `ai_columns` (GRAPH-009, AI-002; card Q1c): what the columns of a spreadsheet mean, as a mapping that
//! fills in the import form.
//!
//! The input is what the form shows: the columns with what the local rules made of them, and a few of
//! the first rows (`POST /cases/{id}/tables/read`). An adapter crate can't use `heimdall-tables`, so
//! the file isn't read again here. The case's model names the things of a row and the column behind
//! each of their properties; what doesn't fit the FollowTheMoney model or the columns is left out
//! ([`reply`]).
//!
//! One model call, one result. Nothing is loaded and nothing is written to the graph: the operator
//! corrects the form, previews it and imports.

pub mod reply;
pub mod table;
pub mod types;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{LlmSession, structured};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result, pystr,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use reply::ColumnReply;

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");
/// The prompt file.
pub const PROMPT: &str = "map_columns";

const MAX_COLUMNS: usize = 200;
const MAX_ROWS: usize = 20;
const MAX_EXAMPLES: usize = 5;
/// Characters of what the operator says about the file.
const MAX_ABOUT: usize = 1_000;
/// Characters the input may hold in all.
const MAX_INPUT: usize = 500_000;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_columns's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> AiColumns {
    AiColumns
}

// ---------- the input ----------

/// The job input: a table as the import form shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnsInput {
    /// The file, evidence of the case.
    pub evidence_sha256: String,
    /// The sheet of a workbook.
    #[serde(default)]
    pub sheet: Option<String>,
    /// Rows of the whole table.
    #[serde(default)]
    pub rows_total: Option<u64>,
    pub columns: Vec<InputColumn>,
    /// Some of the first rows, each with a cell for every column.
    #[serde(default)]
    pub rows: Vec<Vec<Option<String>>>,
    /// What the operator says about the file.
    #[serde(default)]
    pub about: String,
}

/// A column with what the local rules made of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputColumn {
    pub name: String,
    /// `phone`, `date`, `text`, ...
    #[serde(default)]
    pub looks: String,
    /// Rows with a value in it.
    #[serde(default)]
    pub filled: u64,
    #[serde(default)]
    pub examples: Vec<String>,
}

impl AdapterInput for ColumnsInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let one = |field: &str, msg: String| Err(vec![InputError::at(field, msg)]);
        let input: Self = match serde_json::from_value(raw.clone()) {
            Ok(input) => input,
            Err(error) => return Err(vec![InputError::new(Vec::new(), error.to_string())]),
        };
        let sha = &input.evidence_sha256;
        if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return one("evidence_sha256", "String should match pattern '^[0-9a-f]{64}$'".to_owned());
        }
        if input.columns.is_empty() || input.columns.len() > MAX_COLUMNS {
            return one("columns", format!("from 1 to {MAX_COLUMNS} columns"));
        }
        if input.columns.iter().any(|c| c.name.is_empty() || c.examples.len() > MAX_EXAMPLES) {
            return one("columns", format!("each needs its name and takes up to {MAX_EXAMPLES} examples"));
        }
        if input.rows.len() > MAX_ROWS || input.rows.iter().any(|row| row.len() != input.columns.len()) {
            return one("rows", format!("up to {MAX_ROWS} rows, each with a cell for every column"));
        }
        if pystr::len(&input.about) > MAX_ABOUT {
            return one("about", format!("at most {MAX_ABOUT} characters"));
        }
        if raw.to_string().len() > MAX_INPUT {
            return one("rows", "the cells are too long; send the first characters of each".to_owned());
        }
        Ok(input)
    }

    fn json_schema() -> Value {
        json!({
            "title": "ColumnsInput",
            "type": "object",
            "description": "A table as POST /cases/{case_id}/tables/read gives it. The import screen of a case fills this in.",
            "additionalProperties": false,
            "properties": {
                "evidence_sha256": {
                    "type": "string", "pattern": "^[0-9a-f]{64}$", "title": "File",
                    "description": "A CSV or Excel file of this case",
                },
                "sheet": {"anyOf": [{"type": "string"}, {"type": "null"}], "default": null, "title": "Sheet"},
                "rows_total": {
                    "anyOf": [{"type": "integer", "minimum": 0}, {"type": "null"}], "default": null,
                    "title": "Rows of the whole table",
                },
                "columns": {
                    "type": "array", "title": "Columns", "minItems": 1, "maxItems": MAX_COLUMNS,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "name": {"type": "string"},
                            "looks": {"type": "string", "default": ""},
                            "filled": {"type": "integer", "minimum": 0, "default": 0},
                            "examples": {"type": "array", "items": {"type": "string"}, "maxItems": MAX_EXAMPLES, "default": []},
                        },
                        "required": ["name"],
                    },
                },
                "rows": {
                    "type": "array", "title": "First rows", "maxItems": MAX_ROWS, "default": [],
                    "description": "Each with a cell for every column, null where it is empty",
                    "items": {"type": "array", "items": {"anyOf": [{"type": "string"}, {"type": "null"}]}},
                },
                "about": {
                    "type": "string", "title": "About the file", "maxLength": MAX_ABOUT, "default": "",
                    "description": "What you know about the file",
                },
            },
            "required": ["evidence_sha256", "columns"],
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

// ---------- the result ----------

/// What a model takes the columns for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColumnProposal {
    pub evidence_sha256: String,
    pub sheet: Option<String>,
    /// A mapping for `tables/preview` and `tables/import`; None when nothing in the answer stands.
    pub mapping: Option<Value>,
    /// What one row is, in the model's words.
    pub rows_about: String,
    /// What the model asks the operator to check.
    pub unsure: Vec<String>,
    /// What the model said and the checks refused.
    pub dropped: Vec<String>,
    /// Rows the model saw.
    pub rows_shown: usize,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
}

// ---------- the question ----------

/// The adapter's `[config]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub max_chars: usize,
    /// None: the latest.
    pub prompt_version: Option<i64>,
}

impl Settings {
    pub fn read(config: &Map<String, Value>) -> Result<Self, AdapterError> {
        let number = |key: &str| {
            let value = config.get(key).and_then(Value::as_i64).filter(|v| *v >= 0);
            let wrong = || AdapterError::not_configured(format!("ai_columns: config {key} is not a number"));
            value.ok_or_else(wrong)
        };
        let version = number("prompt_version")?;
        Ok(Self {
            max_chars: usize::try_from(number("max_chars")?).unwrap_or(usize::MAX),
            prompt_version: (version > 0).then_some(version),
        })
    }
}

/// Asks `llm` what the columns mean: everything between reading the input and writing the result, so
/// that the check on tables with known answers asks exactly what a job asks.
pub async fn propose(
    llm: &dyn LlmSession,
    input: &ColumnsInput,
    file_name: Option<&str>,
    settings: Settings,
) -> Result<ColumnProposal, AdapterError> {
    // A local model may take less, and the types and rules need their room there too.
    let fixed = i64::try_from(pystr::len(types::text())).unwrap_or(i64::MAX).saturating_add(8_000);
    let room = llm.input_chars().await?.map_or(settings.max_chars, |all| {
        usize::try_from(all.saturating_sub(fixed)).unwrap_or(0).min(settings.max_chars)
    });
    let Some(shown) = table::shown(input, room) else {
        return Err(AdapterError::invalid_input(
            "the table has more columns than the case's model can read at once; choose them by hand",
        ));
    };
    let quoted = |text: &str| Value::from(pystr::prefix(text, 200)).to_string().replace('<', "\\u003c");
    let file = file_name.map(|name| format!("The file is called {}.", quoted(name)));
    let sheet = input.sheet.as_deref().map(|name| format!("The sheet is called {}.", quoted(name)));
    let source: Vec<String> = [file, sheet].into_iter().flatten().collect();
    let about = pystr::strip(&input.about);
    let rows_total = match input.rows_total {
        Some(total) => format!("The table has {total} rows. The first {}:", shown.count),
        None => format!("The first {} rows:", shown.count),
    };
    let values = [
        ("types", types::text().to_owned()),
        ("source", if source.is_empty() { "The file has no name.".to_owned() } else { source.join(" ") }),
        ("about", if about.is_empty() { "nothing".to_owned() } else { about.to_owned() }),
        ("columns", shown.columns),
        ("rows_total", rows_total),
        ("rows", shown.rows),
    ];
    let values: BTreeMap<String, String> = values.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    let answer = structured::<ColumnReply>(llm, PROMPT, Vec::new(), settings.prompt_version, values).await?;
    let names: Vec<String> = input.columns.iter().map(|column| column.name.clone()).collect();
    let reading = reply::read(&answer.data, &names);
    let from = |key: &str| answer.provenance.get(key).cloned();
    Ok(ColumnProposal {
        evidence_sha256: input.evidence_sha256.clone(),
        sheet: input.sheet.clone(),
        mapping: reading.mapping,
        rows_about: reading.rows_about,
        unsure: reading.unsure,
        dropped: reading.dropped,
        rows_shown: shown.count,
        provider: from("provider"),
        model: from("model"),
        prompt: from("prompt"),
    })
}

// ---------- the adapter ----------

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiColumns;

#[async_trait]
impl Adapter for AiColumns {
    type Input = ColumnsInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ColumnsInput) -> Result<RunSummary, AdapterError> {
        let settings = Settings::read(ctx.config())?;
        let Some(file) = ctx.read_evidence(&input.evidence_sha256).await? else {
            let short = pystr::prefix(&input.evidence_sha256, 12);
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        // Fails here when the case's policy allows no model.
        let llm = ctx.llm()?;
        if ctx.cancelled().is_set() {
            return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
        }
        ctx.progress(20.0, "Reading the columns").await?;
        let result = propose(llm, &input, file.original_name.as_deref(), settings).await?;
        if !result.dropped.is_empty() {
            // Only how many: the lines quote what the model took from the file.
            ctx.log().warning("columns.dropped", &[("count", json!(result.dropped.len()))]);
        }
        emit_result(ctx, &result).await?;
        let things = result.mapping.as_ref().and_then(|m| m["things"].as_array()).map_or(0, Vec::len);
        let message = match things {
            0 => "Couldn't tell what the rows are about".to_owned(),
            1 => "1 thing in each row proposed".to_owned(),
            n => format!("{n} things in each row proposed"),
        };
        Ok(RunSummary { message, results: 1, ..RunSummary::default() })
    }
}
