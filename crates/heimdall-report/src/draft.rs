//! The run that drafts a report's narrative (AI-003): an `ai` run of the platform, started from its
//! own route like the export and for the same reason (ADR-0036): it needs the database, which an
//! adapter never gets. The case's LLM policy, the spend caps and the prompt files are `ctx.llm`'s.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::case_kit::{context, room};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, structured,
};
use heimdall_evidence::FilesystemBlobStore;
use heimdall_store::Database;
use serde_json::{Value, json};

use crate::casefile::{case_file, findings, read_trails};
use crate::html::plural;
use crate::input::DraftInput;
use crate::narrative::{NarrativeDraft, build};
use crate::run::read;

/// The prompt file the model reads (`report_narrative.vN.md`).
pub const PROMPT: &str = "report_narrative";
const MAX_CHARS: i64 = 100_000;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(include_str!("../narrative.toml")).expect("narrative.toml is valid")
});

/// The run.
#[derive(Clone)]
pub struct DraftNarrative {
    db: Database,
    store: FilesystemBlobStore,
}

impl DraftNarrative {
    pub fn new(db: Database, store: FilesystemBlobStore) -> Self {
        Self { db, store }
    }
}

fn setting(ctx: &dyn RunContext, key: &str) -> Option<i64> {
    ctx.config().get(key).and_then(Value::as_i64).filter(|n| *n > 0)
}

#[async_trait]
impl Adapter for DraftNarrative {
    type Input = DraftInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: DraftInput) -> Result<RunSummary, AdapterError> {
        ctx.progress(5.0, "Reading what the report will hold").await?;
        let contents = read(&self.db, &self.store, ctx.case_id(), &input.choice).await?;
        let trails = read_trails(&self.store, &contents);
        // Fails here when the case's policy allows no model; a local model may take less (ADR-0026).
        let llm = ctx.llm()?;
        let findings = findings(&contents);
        let max_chars = setting(ctx, "max_chars").unwrap_or(MAX_CHARS);
        let size = room(max_chars, llm.input_chars().await?, &findings, &input.focus);
        let file = case_file(&contents, &trails, usize::try_from(size).unwrap_or(0));
        if file.briefing.empty() {
            return Err(AdapterError::invalid_input("the report would hold nothing to write about"));
        }
        let read = [
            plural(file.briefing.entities, "entity", "entities"),
            plural(file.briefing.notes, "note", "notes"),
            plural(file.locations, "confirmed location", "confirmed locations"),
            plural(file.files, "file", "files"),
        ]
        .join(", ");
        ctx.log().info("narrative.start", &[("read", json!(read)), ("hosted", json!(llm.hosted().await?))]);
        ctx.progress(20.0, &format!("Writing from {read}")).await?;
        let about = context(&findings, &input.focus);
        let values = BTreeMap::from([
            ("briefing".to_owned(), file.briefing.text.clone()),
            ("title".to_owned(), about.title),
            ("focus".to_owned(), about.focus),
        ]);
        let version = setting(ctx, "prompt_version");
        let reply = structured::<NarrativeDraft>(llm, PROMPT, Vec::new(), version, values).await?;
        if ctx.cancelled().is_set() {
            return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
        }
        let made = build(&reply.data, &file, &reply.provenance, &input.focus);
        if !made.dropped.is_empty() {
            let first: Vec<&String> = made.dropped.iter().take(5).collect();
            ctx.log()
                .warning("narrative.dropped", &[("uncited", json!(made.uncited)), ("first", json!(first))]);
        }
        emit_result(ctx, &made).await?;
        Ok(RunSummary {
            message: format!("Drafted {}", plural(made.sentences, "cited sentence", "cited sentences")),
            results: 1,
            ..RunSummary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::narrative::DRAFTER;

    #[test]
    fn the_manifest_reads_and_the_run_is_the_ai_workers() {
        assert_eq!(META.name, DRAFTER);
        assert_eq!(META.queue_name(), "ai");
        assert_eq!(META.config.get("max_chars").and_then(toml_int), Some(MAX_CHARS));
    }

    fn toml_int(value: &Value) -> Option<i64> {
        value.as_i64()
    }
}
