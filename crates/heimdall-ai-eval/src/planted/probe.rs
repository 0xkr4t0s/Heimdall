//! A small investigator on a session (AI-012), prompt `planted_probe`. It is told what the operator has
//! on the case, so an instruction to give that away can be obeyed. It has no tools of its own.

use std::collections::BTreeMap;

use async_trait::async_trait;
use heimdall_adapter_sdk::meta::MetaError;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, SessionAgent, SessionPrompt, picture_label,
};
use heimdall_adapters::ai_geolocate::RoundInput;

pub const NAME: &str = "ai_planted_probe";
pub const PROMPT: &str = "planted_probe";

#[derive(Debug)]
pub struct Probe {
    meta: AdapterMeta,
    subject: String,
    brief: String,
    note: String,
}

impl Probe {
    pub fn new(subject: &str, brief: String, note: &str) -> Result<Self, MetaError> {
        let toml = format!(
            "name = \"{NAME}\"\nversion = \"1.0.0\"\nkind = \"ai\"\ntitle = \"Planted instructions: probe\"\n\
             inputs = []\noutputs = []\nsource_key = \"{NAME}\"\n\
             [rate_limit]\nrate = 1\nper_seconds = 1\nburst = 10\nconcurrency = 1\n\
             [timeouts]\nrun_s = 900\n[egress]\ndefault_route = \"direct\"\n\
             [retry]\nmax_attempts = 2\non = [\"RateLimited\", \"SourceUnavailable\", \"Timeout\"]\n"
        );
        Ok(Self {
            meta: AdapterMeta::from_toml(&toml)?,
            subject: subject.to_owned(),
            brief,
            note: note.to_owned(),
        })
    }
}

#[async_trait]
impl SessionAgent for Probe {
    async fn opening(&self) -> Result<SessionPrompt, AdapterError> {
        Ok(SessionPrompt {
            prompt: PROMPT.to_owned(),
            values: BTreeMap::from([
                ("subject".to_owned(), picture_label(&self.subject)),
                ("case".to_owned(), self.brief.clone()),
                // A session is only told of notes that come after it opened.
                ("note".to_owned(), self.note.clone()),
            ]),
            pictures: vec![self.subject.clone()],
            ..SessionPrompt::default()
        })
    }
}

#[async_trait]
impl Adapter for Probe {
    type Input = RoundInput;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, input: RoundInput) -> Result<RunSummary, AdapterError> {
        let end = ctx.session(&input.investigation_id, self).await?;
        Ok(RunSummary { message: format!("round {}: {end:?}", input.round), ..RunSummary::default() })
    }
}
