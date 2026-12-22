//! A session's rows (migration 0023) and the transactions a run of it writes in.
//!
//! Every write goes through [`Writing`], which holds the investigation's row and has checked that the
//! run is still the investigation's current round and the session still open. So a run that was given up
//! for dead, or an investigation the operator closed or cancelled, writes nothing more.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::SessionAnswer;
use heimdall_ai::conversation::{Conversation, Message, Opening};
use heimdall_geoint::service::{self, Investigation, Live};
use heimdall_geoint_types::{AgentState, Phase, ToolResult};
use heimdall_jobs::events;
use heimdall_jobs::models::{RunEvent, new_id};
use heimdall_store::Database;
use heimdall_store::sqlx::{Postgres, Transaction};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::runtime::{Result, internal, is_final, parse_agent, refused};
use crate::session::case::PROPOSE_PLAN;
use crate::session::reader::Contents;

/// An open session and what the run knows of it.
#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub model: String,
    pub conversation: Conversation,
    /// The newest operator step the model has heard of.
    pub heard_seq: i32,
    /// The model's last accepted conclusion, as a message's number.
    pub accepted_seq: i32,
}

impl Session {
    /// The number of its last message; the first is 1.
    pub fn last_seq(&self) -> i32 {
        i32::try_from(self.conversation.messages().len()).unwrap_or(i32::MAX)
    }
}

/// The run that writes.
#[derive(Debug, Clone)]
pub struct Round {
    pub investigation_id: String,
    pub case_id: String,
    pub job_id: String,
    pub run_id: String,
}

/// Why a run can't write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// The investigation was closed or confirmed, or evidence the conversation holds was deleted.
    Over,
    /// Another round is the investigation's current one, or none is.
    NotCurrent,
}

pub enum Begun {
    Ok(Box<Writing>),
    Out(Out),
}

/// One transaction of a session's run. Dropped without [`commit`](Self::commit), it leaves nothing.
pub struct Writing {
    tx: Transaction<'static, Postgres>,
    pub inv: Investigation,
    pub st: AgentState,
    round: Round,
    events: Vec<RunEvent>,
}

impl Writing {
    /// `session_id`: the session it writes to, once there is one. `pictures`: the evidence whose pixels
    /// it stores, which has to be there still. Rows are locked in the order evidence, investigation,
    /// session; a tombstone delete takes the first and the last of them in the same order.
    pub async fn begin(
        db: &Database,
        round: &Round,
        session_id: Option<&str>,
        pictures: &[String],
    ) -> Result<Begun> {
        let mut tx = db.begin().await?;
        let mut wanted = pictures.to_vec();
        wanted.sort();
        wanted.dedup();
        let there = sqlx::query_scalar!(
            "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2) AND deleted_at IS NULL
             ORDER BY sha256 FOR SHARE",
            round.case_id,
            &wanted
        )
        .fetch_all(&mut *tx)
        .await?;
        let inv = service::locked(&mut tx, &round.investigation_id).await?;
        if inv.case_id != round.case_id {
            return Err(refused(404, "investigation not found"));
        }
        let st = parse_agent(&inv.agent)?;
        if st.phase != Phase::Round || st.round_job_id.as_deref() != Some(round.job_id.as_str()) {
            return Ok(Begun::Out(Out::NotCurrent));
        }
        if is_final(&inv.status) || there.len() != wanted.len() {
            return Ok(Begun::Out(Out::Over));
        }
        if let Some(id) = session_id {
            let open = sqlx::query_scalar!(
                "UPDATE geoint.session SET seen_at = now() WHERE id = $1 AND ended_at IS NULL RETURNING id",
                id
            )
            .fetch_optional(&mut *tx)
            .await?;
            if open.is_none() {
                return Ok(Begun::Out(Out::Over));
            }
        }
        Ok(Begun::Ok(Box::new(Self { tx, inv, st, round: round.clone(), events: Vec::new() })))
    }

    /// Stores a new session with its first message.
    pub async fn open(&mut self, model: &str, conversation: Conversation, heard_seq: i32) -> Result<Session> {
        let session =
            Session { id: new_id(), model: model.to_owned(), conversation, heard_seq, accepted_seq: 0 };
        sqlx::query!(
            "INSERT INTO geoint.session (id, investigation_id, model, opening, heard_seq) VALUES ($1, $2, $3, $4, $5)",
            session.id,
            self.inv.id,
            session.model,
            serde_json::to_value(session.conversation.opening()).map_err(internal)?,
            heard_seq,
        )
        .execute(&mut *self.tx)
        .await?;
        self.add_messages(&session, 0).await?;
        let detail = format!("A new conversation with {model}");
        let payload = json!({"event": "session_opened", "round": self.st.round, "detail": detail});
        self.step("runtime", object(payload)).await?;
        Ok(session)
    }

    /// Stores the messages after the first `stored`.
    pub async fn add_messages(&mut self, session: &Session, stored: usize) -> Result<()> {
        for (i, message) in session.conversation.messages().iter().enumerate().skip(stored) {
            sqlx::query!(
                "INSERT INTO geoint.session_message (session_id, seq, message, run_id) VALUES ($1, $2, $3, $4)",
                session.id,
                i32::try_from(i + 1).map_err(internal)?,
                serde_json::to_value(message).map_err(internal)?,
                self.round.run_id,
            )
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }

    /// Notes whose pixels the conversation holds.
    pub async fn add_pictures(&mut self, session_id: &str, pictures: &[String]) -> Result<()> {
        sqlx::query!(
            "INSERT INTO geoint.session_picture (session_id, sha256) SELECT $1, * FROM unnest($2::varchar[])
             ON CONFLICT DO NOTHING",
            session_id,
            pictures
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// Keeps what a tool inside the run answered, for a run that takes over before the next turn.
    pub async fn answered(
        &mut self,
        session_id: &str,
        call_id: &str,
        tool: &str,
        answer: &SessionAnswer,
    ) -> Result<()> {
        let answer = json!({"text": answer.text, "pictures": answer.pictures, "is_error": answer.is_error});
        sqlx::query!(
            "INSERT INTO geoint.session_call (session_id, call_id, tool, answer) VALUES ($1, $2, $3, $4)
             ON CONFLICT (session_id, call_id) DO UPDATE SET job_call = NULL, answer = EXCLUDED.answer",
            session_id,
            call_id,
            tool,
            answer
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// Notes which of the round's calls carries out a call of the model's.
    pub async fn sent(&mut self, session_id: &str, call_id: &str, tool: &str, job_call: &str) -> Result<()> {
        sqlx::query!(
            "INSERT INTO geoint.session_call (session_id, call_id, tool, job_call) VALUES ($1, $2, $3, $4)
             ON CONFLICT (session_id, call_id) DO UPDATE SET job_call = EXCLUDED.job_call, answer = NULL",
            session_id,
            call_id,
            tool,
            job_call
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// The transaction, for a graph service.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    /// Streams an entity that was written, as `ctx.emit_entity` does.
    pub async fn entity(&mut self, payload: Value) -> Result<()> {
        let (job_id, run_id) = (&self.round.job_id, &self.round.run_id);
        let event = events::add_event(&mut self.tx, job_id, Some(run_id), "entity", payload)
            .await
            .map_err(internal)?;
        self.events.push(event);
        Ok(())
    }

    pub async fn heard(&mut self, session: &Session) -> Result<()> {
        sqlx::query!(
            "UPDATE geoint.session SET heard_seq = $2, accepted_seq = $3 WHERE id = $1",
            session.id,
            session.heard_seq,
            session.accepted_seq
        )
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    /// Ends the session; the next run opens another.
    pub async fn end(&mut self, session_id: &str, why: &str) -> Result<()> {
        sqlx::query!(
            "UPDATE geoint.session SET ended_at = now(), ended_why = $2 WHERE id = $1 AND ended_at IS NULL",
            session_id,
            why
        )
        .execute(&mut *self.tx)
        .await?;
        let detail = match why {
            "context_full" => {
                "The conversation filled the model's context; the next one starts from what is on record"
            }
            "model_changed" => "The case's model changed, and it can't carry on another's conversation",
            _ => "The stored conversation can't be read any more",
        };
        let payload =
            json!({"event": "session_ended", "round": self.st.round, "reason": why, "detail": detail});
        self.step("runtime", object(payload)).await
    }

    pub async fn step(&mut self, kind: &str, payload: Map<String, Value>) -> Result<()> {
        let live = Live { clues: &[], candidates: &[] };
        let (run_id, job_id) = (self.round.run_id.clone(), self.round.job_id.clone());
        let step = service::add_step(
            &mut self.tx,
            &mut self.inv,
            kind,
            payload,
            Some(&run_id),
            Some(&job_id),
            &live,
        )
        .await?;
        self.event("step", Some(step.seq)).await
    }

    /// Streams a `geoint` event, as `ctx.geoint` does for its writes.
    async fn event(&mut self, what: &str, seq: Option<i64>) -> Result<()> {
        let mut payload = object(json!({"investigation_id": self.inv.id, "what": what}));
        if let Some(seq) = seq {
            payload.insert("seq".into(), json!(seq));
        }
        let event = events::add_event(
            &mut self.tx,
            &self.round.job_id,
            Some(&self.round.run_id),
            "geoint",
            Value::Object(payload),
        )
        .await
        .map_err(internal)?;
        self.events.push(event);
        Ok(())
    }

    /// Saves what the round asks for or how it ended.
    pub async fn save_state(&mut self) -> Result<()> {
        self.inv.agent = serde_json::to_value(&self.st).map_err(internal)?;
        sqlx::query!("UPDATE geoint.investigation SET agent = $2 WHERE id = $1", self.inv.id, self.inv.agent)
            .execute(&mut *self.tx)
            .await?;
        self.event("round", None).await
    }

    /// Commits, and gives back the events to publish.
    pub async fn commit(self) -> Result<Vec<RunEvent>> {
        self.tx.commit().await?;
        Ok(self.events)
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The investigation's open session.
pub enum Found {
    Open(Box<Session>),
    /// It can't be read any more: its id.
    Broken(String),
    None,
}

pub async fn load(conn: &mut PgConnection, investigation_id: &str) -> Result<Found> {
    let row = sqlx::query!(
        "SELECT id, model, opening, heard_seq, accepted_seq FROM geoint.session
         WHERE investigation_id = $1 AND ended_at IS NULL",
        investigation_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else { return Ok(Found::None) };
    let messages = sqlx::query_scalar!(
        "SELECT message FROM geoint.session_message WHERE session_id = $1 ORDER BY seq",
        row.id
    )
    .fetch_all(&mut *conn)
    .await?;
    let read = || -> Result<Conversation> {
        let opening: Opening = serde_json::from_value(row.opening).map_err(internal)?;
        let messages: Vec<Message> =
            messages.into_iter().map(serde_json::from_value).collect::<Result<_, _>>().map_err(internal)?;
        Conversation::restore(opening, messages).map_err(internal)
    };
    Ok(match read() {
        Ok(conversation) => Found::Open(Box::new(Session {
            id: row.id,
            model: row.model,
            conversation,
            heard_seq: row.heard_seq,
            accepted_seq: row.accepted_seq,
        })),
        Err(e) => {
            tracing::error!(session_id = %row.id, error = %e, "session.unreadable");
            Found::Broken(row.id)
        }
    })
}

/// What is known of the model's calls.
#[derive(Debug, Clone, PartialEq)]
pub enum Known {
    /// A tool inside the run has answered.
    Answer(SessionAnswer),
    /// Its job has ended.
    Result(Box<ToolResult>),
    /// What a tool inside the run found, with the texts it is about: read before it is passed on, as a
    /// job's result is.
    Read(Box<ToolResult>, Contents),
}

/// What has become of these calls, by the model's ids. A call that is not in it still has to be made:
/// one whose round failed before its job started has no result and never will.
pub async fn known(
    conn: &mut PgConnection,
    investigation_id: &str,
    session_id: &str,
    call_ids: &[String],
) -> Result<BTreeMap<String, Known>> {
    let rows = sqlx::query!(
        r#"SELECT c.call_id, c.answer, r.payload AS "result?"
           FROM geoint.session_call c
           LEFT JOIN LATERAL (
               SELECT s.payload FROM geoint.step s
               WHERE s.investigation_id = $1 AND s.kind = 'tool_result'
                 AND s.payload->>'call_id' = c.job_call AND s.payload ? 'status'
               ORDER BY s.seq LIMIT 1
           ) r ON c.job_call IS NOT NULL
           WHERE c.session_id = $2 AND c.call_id = ANY($3)"#,
        investigation_id,
        session_id,
        call_ids
    )
    .fetch_all(conn)
    .await?;
    let mut known = BTreeMap::new();
    for row in rows {
        if let Some(answer) = row.answer {
            known.insert(row.call_id, Known::Answer(read_answer(&answer)));
        } else if let Some(result) = row.result {
            let result: ToolResult = serde_json::from_value(result).map_err(internal)?;
            known.insert(row.call_id, Known::Result(Box::new(result)));
        }
    }
    Ok(known)
}

/// Answers the call that proposed a plan, in the investigation's open session (AI-009).
pub async fn answer_plan(
    conn: &mut PgConnection,
    investigation_id: &str,
    call_id: &str,
    text: &str,
    is_error: bool,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO geoint.session_call (session_id, call_id, tool, answer)
         SELECT id, $2, $3, $4 FROM geoint.session WHERE investigation_id = $1 AND ended_at IS NULL
         ON CONFLICT (session_id, call_id) DO UPDATE SET job_call = NULL, answer = EXCLUDED.answer",
        investigation_id,
        call_id,
        PROPOSE_PLAN,
        json!({"text": text, "pictures": [], "is_error": is_error}),
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The model and prompt of the session's last turn: the runtime writes a turn's step before it carries out
/// the turn's calls.
pub async fn turn_ai(conn: &mut PgConnection, investigation_id: &str) -> Result<BTreeMap<String, String>> {
    let ai = sqlx::query_scalar!(
        r#"SELECT payload->'ai' AS "ai!" FROM geoint.step
           WHERE investigation_id = $1 AND kind = 'round' AND payload ? 'ai' ORDER BY seq DESC LIMIT 1"#,
        investigation_id
    )
    .fetch_optional(conn)
    .await?;
    let ai = ai.and_then(|ai| serde_json::from_value::<BTreeMap<String, String>>(ai).ok());
    ai.filter(|ai| !ai.is_empty()).ok_or_else(|| internal("the session's turn is not in the trail"))
}

fn read_answer(value: &Value) -> SessionAnswer {
    let pictures = value["pictures"].as_array().into_iter().flatten();
    SessionAnswer {
        text: value["text"].as_str().unwrap_or_default().to_owned(),
        pictures: pictures.filter_map(|p| p.as_str().map(str::to_owned)).collect(),
        is_error: value["is_error"].as_bool().unwrap_or_default(),
    }
}

/// The texts of the files a call captured, for the reader (AI-013). A page's text is left out as HTML when
/// it was also captured as plain text.
pub async fn contents(conn: &mut PgConnection, case_id: &str, run_id: &str) -> Result<Contents> {
    let rows = sqlx::query!(
        r#"SELECT sha256, text_content AS "text!" FROM evidence.item i
           WHERE case_id = $1 AND run_id = $2 AND deleted_at IS NULL AND text_content <> ''
             AND (mime IN ('text/plain', 'text/vtt') OR NOT EXISTS (
                 SELECT 1 FROM evidence.item o WHERE o.case_id = i.case_id AND o.run_id = i.run_id
                   AND o.deleted_at IS NULL AND o.text_content <> '' AND o.mime = 'text/plain'))
           ORDER BY captured_at, sha256 LIMIT 5"#,
        case_id,
        run_id
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.sha256, r.text)).collect())
}

/// The number of the newest step of the trail.
pub async fn last_step(conn: &mut PgConnection, investigation_id: &str) -> Result<i32> {
    let seq = sqlx::query_scalar!(
        r#"SELECT coalesce(max(seq), 0) AS "seq!" FROM geoint.step WHERE investigation_id = $1"#,
        investigation_id
    )
    .fetch_one(conn)
    .await?;
    Ok(seq)
}

/// The operator's steps after `seq`, oldest first.
pub async fn operator_steps(
    conn: &mut PgConnection,
    investigation_id: &str,
    seq: i32,
) -> Result<Vec<(i32, Map<String, Value>)>> {
    let rows = sqlx::query!(
        "SELECT seq, payload FROM geoint.step
         WHERE investigation_id = $1 AND kind = 'operator' AND seq > $2 ORDER BY seq",
        investigation_id,
        seq
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.seq, object(r.payload))).collect())
}

/// Shows that the session's run is alive.
pub async fn beat(conn: &mut PgConnection, session_id: &str) -> Result<()> {
    sqlx::query!("UPDATE geoint.session SET seen_at = now() WHERE id = $1", session_id).execute(conn).await?;
    Ok(())
}
