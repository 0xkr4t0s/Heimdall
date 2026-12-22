//! `ctx.geoint`: what an `ai` adapter run writes to a geolocation investigation (13 §4, GEO-010).
//! Port of `jobs/geoint.py`. Each call is one transaction through `heimdall_geoint::service` with
//! the run as the writer, and streams a `geoint` run event naming the investigation and what
//! changed.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::GeointSession;
use heimdall_adapter_sdk::context::GeointStatus;
use heimdall_core::AdapterError;
use heimdall_geoint::service::{self, GeointError, Writer};
use heimdall_geoint_types::{CandidateIn, CandidateScore, ClueIn, StepKind, ToolBox, ToolRequest, Usage};
use heimdall_store::Database;
use redis::aio::ConnectionManager;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use tokio::sync::OnceCell;

use crate::agent::{AgentHook, RoundEnd, to_adapter_error};
use crate::context::Failure;
use crate::events::{add_event, publish};

const AI_PROVENANCE: &str = "ai adapters state the model and prompt of their output (AI-002): pass ai=";

pub struct WorkerGeoint {
    db: Database,
    redis: ConnectionManager,
    adapter: String,
    case_id: String,
    run_id: String,
    job_id: String,
    pub(crate) agent: Arc<dyn AgentHook>,
    /// The investigation this run's job is a round of, once looked up.
    round_of: OnceCell<Option<String>>,
    failure: Arc<Failure>,
}

/// What a write changed, for the event.
enum Changed {
    Ids(Vec<String>),
    Seq(i64),
    Nothing,
}

/// Who writes.
pub struct GeointRun {
    pub adapter: String,
    pub case_id: String,
    pub run_id: String,
    pub job_id: String,
}

impl WorkerGeoint {
    pub fn new(
        db: Database,
        redis: ConnectionManager,
        run: GeointRun,
        agent: Arc<dyn AgentHook>,
        failure: Arc<Failure>,
    ) -> Self {
        Self {
            db,
            redis,
            adapter: run.adapter,
            case_id: run.case_id,
            run_id: run.run_id,
            job_id: run.job_id,
            agent,
            round_of: OnceCell::new(),
            failure,
        }
    }

    fn writer(&self, ai: Option<&BTreeMap<String, String>>) -> Writer {
        Writer {
            actor: format!("adapter:{}", self.adapter),
            run_id: Some(self.run_id.clone()),
            job_id: Some(self.job_id.clone()),
            ai_meta: ai
                .filter(|a| !a.is_empty())
                .map(|a| a.iter().map(|(k, v)| (k.clone(), json!(v))).collect()),
        }
    }

    fn db_error(&self, e: impl std::fmt::Display) -> AdapterError {
        self.failure.internal("DatabaseError", e)
    }

    fn geoint_error(&self, what: &str, err: GeointError) -> AdapterError {
        match err {
            GeointError::Refused { detail, .. } => {
                AdapterError::parse_error(format!("geoint {what}: {detail}"))
            }
            other => self.failure.internal("GeointError", other),
        }
    }

    /// Whether this run's job is a round the agent runtime started for that investigation.
    async fn is_round_of(&self, investigation_id: &str) -> Result<bool, AdapterError> {
        let round_of = self
            .round_of
            .get_or_try_init(|| async {
                let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
                sqlx::query_scalar!("SELECT investigation_id FROM jobs.job WHERE id = $1", self.job_id)
                    .fetch_optional(&mut *conn)
                    .await
                    .map(Option::flatten)
                    .map_err(|e| self.db_error(e))
            })
            .await?;
        Ok(round_of.as_deref() == Some(investigation_id))
    }

    async fn in_ledger(&self) -> Result<bool, AdapterError> {
        let mut conn = self.db.acquire().await.map_err(|e| self.db_error(e))?;
        let totals =
            heimdall_ai::ledger::totals(&mut conn, None, None, Some(std::slice::from_ref(&self.job_id)))
                .await
                .map_err(|e| self.db_error(e))?;
        Ok(totals.calls > 0)
    }

    /// One write in its own transaction, then its `geoint` event.
    async fn write<T, F>(
        &self,
        investigation_id: &str,
        what: &str,
        write: F,
        ids: fn(&T) -> Changed,
    ) -> Result<T, AdapterError>
    where
        F: for<'c> FnOnce(&'c mut PgConnection) -> futures::future::BoxFuture<'c, Result<T, GeointError>>,
    {
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        let out = write(&mut tx).await.map_err(|e| self.geoint_error(what, e))?;
        let mut payload = Map::new();
        payload.insert("investigation_id".into(), json!(investigation_id));
        payload.insert("what".into(), json!(what));
        match ids(&out) {
            Changed::Ids(list) => {
                payload.insert("ids".into(), json!(list));
            }
            Changed::Seq(seq) => {
                payload.insert("seq".into(), json!(seq));
            }
            Changed::Nothing => {}
        }
        let event = add_event(&mut tx, &self.job_id, Some(&self.run_id), "geoint", Value::Object(payload))
            .await
            .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        publish(&self.redis, &event, Some(&self.adapter))
            .await
            .map_err(|e| self.failure.internal("RedisError", e))?;
        Ok(out)
    }
}

#[async_trait]
impl GeointSession for WorkerGeoint {
    async fn add_clues(
        &self,
        investigation_id: &str,
        clues: Vec<ClueIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError> {
        if ai.is_empty() {
            return Err(AdapterError::parse_error(AI_PROVENANCE));
        }
        let w = self.writer(Some(ai));
        let (inv, case_id) = (investigation_id.to_owned(), self.case_id.clone());
        let rows = self
            .write(
                investigation_id,
                "clues",
                move |c| {
                    Box::pin(async move { service::add_clues(c, &inv, &clues, &w, Some(&case_id)).await })
                },
                |rows| Changed::Ids(rows.iter().map(|r| r.id.clone()).collect()),
            )
            .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    async fn add_candidates(
        &self,
        investigation_id: &str,
        candidates: Vec<CandidateIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError> {
        if ai.is_empty() {
            return Err(AdapterError::parse_error(AI_PROVENANCE));
        }
        let w = self.writer(Some(ai));
        let (inv, case_id) = (investigation_id.to_owned(), self.case_id.clone());
        let rows = self
            .write(
                investigation_id,
                "candidates",
                move |c| {
                    Box::pin(async move {
                        service::add_candidates(c, &inv, &candidates, &w, Some(&case_id), None).await
                    })
                },
                |rows| Changed::Ids(rows.iter().map(|r| r.id.clone()).collect()),
            )
            .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    async fn score_candidates(
        &self,
        investigation_id: &str,
        scores: Vec<CandidateScore>,
    ) -> Result<(), AdapterError> {
        let w = self.writer(None);
        let (inv, case_id) = (investigation_id.to_owned(), self.case_id.clone());
        self.write(
            investigation_id,
            "scores",
            move |c| Box::pin(async move { service::score_candidates(c, &inv, &scores, &w, &case_id).await }),
            |rows| Changed::Ids(rows.iter().map(|r| r.id.clone()).collect()),
        )
        .await?;
        Ok(())
    }

    async fn add_step(
        &self,
        investigation_id: &str,
        kind: StepKind,
        payload: Map<String, Value>,
    ) -> Result<i64, AdapterError> {
        let w = self.writer(None);
        let (inv, case_id) = (investigation_id.to_owned(), self.case_id.clone());
        let step = self
            .write(
                investigation_id,
                "step",
                move |c| {
                    Box::pin(
                        async move { service::run_step(c, &inv, &w, &case_id, kind.as_str(), payload).await },
                    )
                },
                |st| Changed::Seq(st.seq),
            )
            .await?;
        Ok(step.seq)
    }

    async fn update(
        &self,
        investigation_id: &str,
        status: Option<GeointStatus>,
        skills: Option<Vec<String>>,
        used: Option<Usage>,
    ) -> Result<(), AdapterError> {
        let mut status = status.map(|s| match s {
            GeointStatus::Open => "open",
            GeointStatus::Running => "running",
            GeointStatus::Waiting => "waiting",
        });
        let mut used = used;
        if self.is_round_of(investigation_id).await? {
            // The runtime owns the status of an investigation it runs, and counts its rounds and
            // tool calls when it queues them (13 §4); a round reports the tokens it spent.
            status = None;
            if let Some(u) = used.as_mut() {
                u.rounds = 0;
                u.tool_calls = 0;
                if self.in_ledger().await? {
                    // Its `ctx.llm` calls are in the spend ledger, which the runtime counts (AI-011):
                    // counting the round's own report as well would count them twice.
                    u.input_tokens = 0;
                    u.output_tokens = 0;
                }
            }
        }
        let w = self.writer(None);
        let (inv, case_id) = (investigation_id.to_owned(), self.case_id.clone());
        self.write(
            investigation_id,
            "investigation",
            move |c| {
                Box::pin(async move {
                    service::record_run(c, &inv, &w, &case_id, status, skills.as_deref(), used.as_ref()).await
                })
            },
            |_| Changed::Nothing,
        )
        .await?;
        Ok(())
    }

    async fn tools(&self, investigation_id: &str) -> Result<ToolBox, AdapterError> {
        self.agent.tools(investigation_id, &self.case_id).await.map_err(|e| to_adapter_error("tools", e))
    }

    async fn finish_round(
        &self,
        investigation_id: &str,
        tool_calls: Vec<ToolRequest>,
        done: Option<String>,
    ) -> Result<(), AdapterError> {
        let end = RoundEnd {
            investigation_id: investigation_id.to_owned(),
            case_id: self.case_id.clone(),
            job_id: self.job_id.clone(),
            run_id: self.run_id.clone(),
            tool_calls,
            done,
        };
        self.agent.finish_round(end).await.map_err(|e| to_adapter_error("finish_round", e))?;
        let mut tx = self.db.begin().await.map_err(|e| self.db_error(e))?;
        let event = add_event(
            &mut tx,
            &self.job_id,
            Some(&self.run_id),
            "geoint",
            json!({"investigation_id": investigation_id, "what": "round"}),
        )
        .await
        .map_err(|e| self.db_error(e))?;
        tx.commit().await.map_err(|e| self.db_error(e))?;
        publish(&self.redis, &event, Some(&self.adapter))
            .await
            .map_err(|e| self.failure.internal("RedisError", e))
    }
}
