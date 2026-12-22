//! `core.question` and what belongs to it (docs/03 §2).
//!
//! A question that has ended isn't changed any more. [`change_step`] and [`follow_up`] make a new one
//! that starts with a copy of the conversation, because the model's past can't be edited: the Claude API
//! refuses a conversation in which anything before the last turn differs. So a step that is changed
//! takes what came after it along, and the old question stays as it was.
//!
//! While a worker answers a question it holds it by a token of its own. [`hold`] opens every write with
//! that, so a worker that was taken for dead, or whose question was deleted, writes nothing.

use ::time::OffsetDateTime;
use heimdall_ai::conversation::{Conversation, Message, Opening, Part, ToolResult};
use heimdall_core::ids::new_id;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_http::FieldError;
use heimdall_store::audit::{self, AuditError, Entry};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;

use crate::HOSTED;
use crate::answer::Answer;
use crate::reader::Outside;
use crate::shape::{clean, texts};
use crate::tools;

/// The most cases that can be named; every case at once needs no names.
pub const MOST_CASES: usize = 50;
pub const MOST_CHARS: usize = 2_000;
/// Seconds without a sign of life after which another worker takes a question over.
const STALE_S: i32 = 60;
const LISTED: i64 = 100;

#[derive(Debug, thiserror::Error)]
pub enum AskError {
    #[error("question not found")]
    NotFound,
    /// It can't be done as things are.
    #[error("{0}")]
    Refused(String),
    #[error("{}", .0.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<FieldError>),
    #[error("{0}")]
    Broken(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] AuditError),
}

pub type Result<T, E = AskError> = std::result::Result<T, E>;

fn refused(why: impl Into<String>) -> AskError {
    AskError::Refused(why.into())
}

fn invalid(field: &'static str, why: impl Into<String>) -> AskError {
    AskError::Invalid(vec![FieldError::new(["body", field], why)])
}

// --- what is read ---------------------------------------------------------------------------------

/// A question in a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listed {
    pub id: String,
    pub text: String,
    /// `queued`, `running`, `done`, `failed` or `stopped`.
    pub status: String,
    /// `answered`, `partly` or `not_held`, once it is done.
    pub answer_status: Option<String>,
    pub everywhere: bool,
    /// The first question of its line, and what this one was made from.
    pub root_id: String,
    pub parent_id: Option<String>,
    /// The step that was changed or run again; none for a further question.
    pub changed_step: Option<i32>,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseOf {
    pub id: String,
    pub title: String,
}

/// A case a question didn't use, and the AI policy that kept it out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub id: String,
    pub title: String,
    pub policy: String,
}

/// What a question's own calls cost.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Cost {
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost_micros: i64,
    /// Calls with no price known, missing from the cost.
    pub unpriced_calls: i64,
}

/// One search.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    /// The model calls it `S<seq>`.
    pub seq: i32,
    pub tool: String,
    /// What was run, as the matching route of the API takes it.
    pub input: Value,
    /// `model`, or `operator` for one that the operator changed.
    pub by: String,
    /// What the model was given.
    pub result: Option<Value>,
    pub error: Option<String>,
    /// None while it waits or runs.
    #[serde(serialize_with = "opt_time")]
    pub ran_at: Option<OffsetDateTime>,
    #[serde(skip)]
    pub message: i32,
    #[serde(skip)]
    pub call_id: String,
}

/// A question with all the operator sees of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub head: Listed,
    /// The cases it was asked of; empty when it was asked of all.
    pub cases: Vec<CaseOf>,
    pub left_out: Vec<LeftOut>,
    pub steps: Vec<Step>,
    pub answer: Option<Answer>,
    pub error_class: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
    pub cost: Cost,
    #[serde(serialize_with = "opt_time")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(serialize_with = "opt_time")]
    pub ended_at: Option<OffsetDateTime>,
    /// Every question of its line, this one included, the first one first.
    pub line: Vec<Listed>,
}

/// The questions, newest first: all, or those that were asked of a case or hold something of it.
pub async fn list(conn: &mut PgConnection, case_id: Option<&str>) -> Result<Vec<Listed>> {
    let rows = sqlx::query_as!(
        Listed,
        r#"SELECT id, text, status, answer->>'status' AS answer_status, everywhere, root_id, parent_id,
                  changed_step, created_at
           FROM core.question q
           WHERE $1::text IS NULL OR EXISTS (SELECT 1 FROM core.question_case c
                 WHERE c.question_id = q.id AND c.case_id = $1 AND (c.asked OR c.shown))
           ORDER BY created_at DESC, id DESC LIMIT $2"#,
        case_id,
        LISTED
    )
    .fetch_all(conn)
    .await?;
    Ok(rows)
}

pub async fn show(conn: &mut PgConnection, id: &str) -> Result<Shown> {
    let row = sqlx::query!(
        r#"SELECT root_id, answer, error_class, error, model, started_at, ended_at
           FROM core.question WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AskError::NotFound)?;
    let line = sqlx::query_as!(
        Listed,
        r#"SELECT id, text, status, answer->>'status' AS answer_status, everywhere, root_id, parent_id,
                  changed_step, created_at
           FROM core.question WHERE root_id = $1 ORDER BY created_at, id"#,
        row.root_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let head = line.iter().find(|l| l.id == id).cloned().ok_or(AskError::NotFound)?;
    let cases = sqlx::query!(
        r#"SELECT c.id, c.title, q.asked, q.left_out FROM core.question_case q
           JOIN core."case" c ON c.id = q.case_id WHERE q.question_id = $1 ORDER BY c.title, c.id"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let left_out = cases
        .iter()
        .filter_map(|c| {
            let policy = c.left_out.clone()?;
            Some(LeftOut { id: c.id.clone(), title: c.title.clone(), policy })
        })
        .collect();
    let cases = cases.into_iter().filter(|c| c.asked).map(|c| CaseOf { id: c.id, title: c.title }).collect();
    let cost = sqlx::query_as!(
        Cost,
        r#"SELECT count(*) AS "calls!", coalesce(sum(input_tokens), 0)::bigint AS "input_tokens!",
                  coalesce(sum(output_tokens), 0)::bigint AS "output_tokens!",
                  coalesce(sum(cost_micros), 0)::bigint AS "cost_micros!",
                  count(*) FILTER (WHERE cost_micros IS NULL) AS "unpriced_calls!"
           FROM core.ai_usage WHERE question_id = $1"#,
        id
    )
    .fetch_one(&mut *conn)
    .await?;
    let answer = row
        .answer
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| AskError::Broken(format!("the answer of {id} can't be read: {e}")))?;
    Ok(Shown {
        head,
        cases,
        left_out,
        steps: steps(conn, id).await?,
        answer,
        error_class: row.error_class,
        error: row.error,
        model: row.model,
        cost,
        started_at: row.started_at,
        ended_at: row.ended_at,
        line,
    })
}

async fn steps(conn: &mut PgConnection, id: &str) -> Result<Vec<Step>, sqlx::Error> {
    sqlx::query_as!(
        Step,
        "SELECT seq, tool, input, by, result, error, ran_at, message, call_id
         FROM core.question_step WHERE question_id = $1 ORDER BY seq",
        id
    )
    .fetch_all(conn)
    .await
}

// --- asking ---------------------------------------------------------------------------------------

/// A question's words, without the space around them.
pub fn worded(field: &'static str, text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MOST_CHARS || text.contains('\0') {
        return Err(invalid(field, format!("a question of 1 to {MOST_CHARS} characters")));
    }
    Ok(text.to_owned())
}

fn entry(action: &str, id: &str, cases: Option<&[String]>) -> Entry {
    let entry = Entry::new("operator", action).subject("question", id);
    match cases {
        // The log of a case leaves with its export, so a question of several is in none of theirs.
        Some([one]) => entry.case(one),
        Some(cases) => entry.detail("cases", cases.to_vec()),
        None => entry.detail("cases", "all"),
    }
}

/// Asks `text` of the cases, or of all without any named; the question's id.
pub async fn ask(conn: &mut PgConnection, text: &str, cases: Option<Vec<String>>) -> Result<String> {
    let text = worded("question", text)?;
    let id = new_id();
    let open = match &cases {
        None => {
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM core."case" WHERE llm_policy = $1"#, HOSTED)
                .fetch_one(&mut *conn)
                .await?
                > 0
        }
        Some(ids) => {
            if ids.is_empty() || ids.len() > MOST_CASES {
                let why = format!("from 1 to {MOST_CASES} cases, or none of this for all");
                return Err(invalid("case_ids", why));
            }
            let found = sqlx::query!(r#"SELECT id, llm_policy FROM core."case" WHERE id = ANY($1)"#, ids)
                .fetch_all(&mut *conn)
                .await?;
            if let Some(unknown) = ids.iter().find(|id| !found.iter().any(|c| c.id == **id)) {
                return Err(invalid("case_ids", format!("there is no case {unknown}")));
            }
            if let ([_], [case]) = (ids.as_slice(), found.as_slice())
                && case.llm_policy != HOSTED
            {
                return Err(refused(match case.llm_policy.as_str() {
                    "disabled" => "AI is off for this case",
                    _ => {
                        "this case is only for the local model, which can't search with tools; asking needs \
                         a hosted one"
                    }
                }));
            }
            found.iter().any(|c| c.llm_policy == HOSTED)
        }
    };
    if !open {
        return Err(refused("the AI policy of every case asked keeps it from hosted models"));
    }
    sqlx::query!(
        "INSERT INTO core.question (id, root_id, text, everywhere) VALUES ($1, $1, $2, $3)",
        id,
        text,
        cases.is_none()
    )
    .execute(&mut *conn)
    .await?;
    if let Some(ids) = &cases {
        sqlx::query!(
            r#"INSERT INTO core.question_case (question_id, case_id, asked)
               SELECT $1, id, true FROM core."case" WHERE id = ANY($2)"#,
            id,
            ids
        )
        .execute(&mut *conn)
        .await?;
    }
    audit::append(conn, entry("question.ask", &id, cases.as_deref())).await?;
    Ok(id)
}

/// The question a new one is made from, locked so that nothing takes its content away meanwhile.
struct Parent {
    text: String,
    root_id: String,
    everywhere: bool,
    model: Option<String>,
    opening: Value,
    conversation: Conversation,
    steps: Vec<Step>,
    done: bool,
}

async fn parent(conn: &mut PgConnection, id: &str) -> Result<Parent> {
    // The files first and then the question, as a tombstone delete locks them.
    sqlx::query!(
        "SELECT i.sha256 FROM evidence.item i
         JOIN core.question_evidence e ON e.sha256 = i.sha256 AND e.case_id = i.case_id
         WHERE e.question_id = $1 ORDER BY i.sha256 FOR SHARE OF i",
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let row = sqlx::query!(
        "SELECT text, root_id, everywhere, model, opening, status, ended_at FROM core.question
         WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(AskError::NotFound)?;
    if row.ended_at.is_none() {
        return Err(refused("it is still being answered; wait for it or stop it first"));
    }
    let opening = row.opening.ok_or_else(|| refused("nothing is left of its conversation; ask it again"))?;
    let closed = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM core.question_case q JOIN core."case" c ON c.id = q.case_id
           WHERE q.question_id = $1 AND q.shown AND c.llm_policy <> $2"#,
        id,
        HOSTED
    )
    .fetch_one(&mut *conn)
    .await?;
    if closed > 0 {
        return Err(refused(
            "the AI policy of a case it read has changed since, and what it read can't be sent again; ask \
             it anew",
        ));
    }
    let conversation = conversation(conn, id, opening.clone()).await?;
    let steps = steps(conn, id).await?;
    Ok(Parent {
        text: row.text,
        root_id: row.root_id,
        everywhere: row.everywhere,
        model: row.model,
        opening,
        conversation,
        steps,
        done: row.status == "done",
    })
}

async fn conversation(conn: &mut PgConnection, id: &str, opening: Value) -> Result<Conversation> {
    let unreadable = |e: String| AskError::Broken(format!("the conversation of {id} can't be read: {e}"));
    let opening: Opening = serde_json::from_value(opening).map_err(|e| unreadable(e.to_string()))?;
    let messages = sqlx::query_scalar!(
        "SELECT message FROM core.question_message WHERE question_id = $1 ORDER BY seq",
        id
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(serde_json::from_value::<Message>)
    .collect::<Result<Vec<_>, _>>()
    .map_err(|e| unreadable(e.to_string()))?;
    Conversation::restore(opening, messages).map_err(|e| unreadable(e.message))
}

/// A new question that begins as `parent` does: its cases, and the files it read.
async fn fork(
    conn: &mut PgConnection,
    parent_id: &str,
    parent: &Parent,
    text: &str,
    changed_step: Option<i32>,
    messages: &[Message],
) -> Result<String> {
    let id = new_id();
    let copied = i32::try_from(messages.len()).unwrap_or(i32::MAX);
    sqlx::query!(
        "INSERT INTO core.question (id, root_id, parent_id, changed_step, text, everywhere, model, opening,
                                    copied)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        id,
        parent.root_id,
        parent_id,
        changed_step,
        text,
        parent.everywhere,
        parent.model,
        parent.opening,
        copied
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO core.question_case (question_id, case_id, asked, shown, left_out)
         SELECT $1, case_id, asked, shown, left_out FROM core.question_case WHERE question_id = $2",
        id,
        parent_id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO core.question_evidence (question_id, case_id, sha256)
         SELECT $1, case_id, sha256 FROM core.question_evidence WHERE question_id = $2",
        id,
        parent_id
    )
    .execute(&mut *conn)
    .await?;
    insert_messages(conn, &id, 0, messages).await?;
    Ok(id)
}

/// Runs step `seq` again, changed when there is an `input`, and has the model go on from there; the new
/// question's id. Steps of the same turn keep their results, and later ones are left behind.
pub async fn change_step(
    conn: &mut PgConnection,
    question: &str,
    seq: i32,
    input: Option<&Value>,
) -> Result<String> {
    let parent = parent(conn, question).await?;
    let step = parent.steps.iter().find(|s| s.seq == seq).ok_or(AskError::NotFound)?;
    let tool =
        tools::tool(&step.tool).ok_or_else(|| refused(format!("there is no {} any more", step.tool)))?;
    let input = match input {
        Some(input) => tool.check(&clean(input.clone())).map_err(|errors| {
            let below = |e: FieldError| FieldError { loc: [vec!["body".into()], e.loc].concat(), ..e };
            AskError::Invalid(errors.into_iter().map(below).collect())
        })?,
        None => step.input.clone(),
    };
    let by = if input == step.input { step.by.as_str() } else { "operator" };
    let upto = usize::try_from(step.message).unwrap_or(0) + 1;
    let messages = parent.conversation.messages().get(..upto).unwrap_or_default();
    let id = fork(conn, question, &parent, &parent.text, Some(seq), messages).await?;
    sqlx::query!(
        "INSERT INTO core.question_step (question_id, seq, message, call_id, tool, input, by, result, error,
                                         ran_at)
         SELECT $1, seq, message, call_id, tool, input, by, result, error, ran_at
         FROM core.question_step WHERE question_id = $2 AND message <= $3 AND seq <> $4",
        id,
        question,
        step.message,
        seq
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO core.question_step (question_id, seq, message, call_id, tool, input, by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        id,
        seq,
        step.message,
        step.call_id,
        step.tool,
        input,
        by
    )
    .execute(&mut *conn)
    .await?;
    let entry = Entry::new("operator", "question.change_step").subject("question", &id);
    audit::append(conn, entry.detail("from", question).detail("step", seq)).await?;
    Ok(id)
}

/// Asks something more in the same conversation; the new question's id.
pub async fn follow_up(conn: &mut PgConnection, question: &str, text: &str) -> Result<String> {
    let text = worded("question", text)?;
    let mut parent = parent(conn, question).await?;
    if !parent.done {
        return Err(refused("it has no answer to go on from; ask anew, or change a step"));
    }
    let given: Vec<ToolResult> = parent
        .conversation
        .pending_calls()
        .iter()
        .map(|call| ToolResult::new(&call.id, vec![Part::text("The operator has the answer.")]))
        .collect();
    let note = format!("The operator asks further. Search again where it needs it:\n{text}");
    parent
        .conversation
        .answer(&given, &[Part::text(note)])
        .map_err(|e| AskError::Broken(format!("{question} can't be gone on with: {}", e.message)))?;
    let messages = parent.conversation.messages().to_vec();
    let id = fork(conn, question, &parent, &text, None, &messages).await?;
    sqlx::query!(
        "INSERT INTO core.question_step (question_id, seq, message, call_id, tool, input, by, result, error,
                                         ran_at)
         SELECT $1, seq, message, call_id, tool, input, by, result, error, ran_at
         FROM core.question_step WHERE question_id = $2",
        id,
        question
    )
    .execute(&mut *conn)
    .await?;
    let entry = Entry::new("operator", "question.follow_up").subject("question", &id);
    audit::append(conn, entry.detail("from", question)).await?;
    Ok(id)
}

/// Stops a question: at once when it waits, else as soon as its worker sees it. One that has ended stays
/// as it is.
pub async fn stop(conn: &mut PgConnection, id: &str) -> Result<()> {
    let found = sqlx::query_scalar!(
        "UPDATE core.question SET stop_asked = ended_at IS NULL,
             status = CASE WHEN status = 'queued' THEN 'stopped' ELSE status END,
             ended_at = CASE WHEN status = 'queued' THEN now() ELSE ended_at END
         WHERE id = $1 RETURNING id",
        id
    )
    .fetch_optional(conn)
    .await?;
    found.map(|_| ()).ok_or(AskError::NotFound)
}

/// Deletes a question with its steps and conversation. Those made from it hold their own copies.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    let found = sqlx::query_scalar!("DELETE FROM core.question WHERE id = $1 RETURNING id", id)
        .fetch_optional(&mut *conn)
        .await?;
    found.ok_or(AskError::NotFound)?;
    audit::append(conn, Entry::new("operator", "question.delete").subject("question", id)).await?;
    Ok(())
}

// --- answering ------------------------------------------------------------------------------------

/// A question a worker holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub id: String,
    /// The worker's token: each claim has its own.
    pub token: String,
    pub attempts: i32,
}

/// The oldest question that waits, or whose worker has gone silent.
pub async fn claim(conn: &mut PgConnection) -> Result<Option<Held>> {
    let token = new_id();
    let row = sqlx::query!(
        "UPDATE core.question SET status = 'running', claimed_by = $1, seen_at = now(),
             started_at = coalesce(started_at, now()), attempts = attempts + 1
         WHERE id = (SELECT id FROM core.question
                     WHERE status = 'queued'
                        OR (status = 'running' AND seen_at < now() - make_interval(secs => $2::int))
                     ORDER BY created_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id, attempts",
        token,
        STALE_S
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| Held { id: r.id, token, attempts: r.attempts }))
}

/// What a worker needs of the question it holds.
#[derive(Debug)]
pub struct Work {
    pub text: String,
    pub everywhere: bool,
    pub model: Option<String>,
    /// None before the first turn.
    pub conversation: Option<Conversation>,
    pub copied: usize,
    pub steps: Vec<Step>,
}

pub async fn work(conn: &mut PgConnection, id: &str) -> Result<Option<Work>> {
    let Some(row) =
        sqlx::query!("SELECT text, everywhere, model, opening, copied FROM core.question WHERE id = $1", id)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(None);
    };
    let conversation = match row.opening {
        Some(opening) => Some(conversation(conn, id, opening).await?),
        None => None,
    };
    Ok(Some(Work {
        text: row.text,
        everywhere: row.everywhere,
        model: row.model,
        conversation,
        copied: usize::try_from(row.copied).unwrap_or(0),
        steps: steps(conn, id).await?,
    }))
}

/// Shows that the worker is alive. Whether it was asked to stop; none when it no longer holds the
/// question.
pub async fn beat(conn: &mut PgConnection, held: &Held) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar!(
        "UPDATE core.question SET seen_at = now() WHERE id = $1 AND claimed_by = $2 AND status = 'running'
         RETURNING stop_asked",
        held.id,
        held.token
    )
    .fetch_optional(conn)
    .await
}

/// The question's row, locked for the rest of the transaction; false when the worker no longer holds it.
pub async fn hold(conn: &mut PgConnection, held: &Held) -> Result<bool, sqlx::Error> {
    Ok(beat(conn, held).await?.is_some())
}

/// The cases a question may use now, by their AI policies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub open: Vec<String>,
    pub left_out: usize,
    /// The one case it was asked of, when it was one.
    pub only: Option<String>,
    /// A case whose content is already in the conversation isn't open any more.
    pub closed: bool,
}

/// Reads the policies, and notes which cases are left out.
pub async fn access(conn: &mut PgConnection, held: &Held, everywhere: bool) -> Result<Access, sqlx::Error> {
    let cases = sqlx::query!(
        r#"SELECT c.id, c.llm_policy, coalesce(q.shown, false) AS "shown!", q.left_out AS "left_out?"
           FROM core."case" c LEFT JOIN core.question_case q ON q.case_id = c.id AND q.question_id = $1
           WHERE $2 OR q.asked ORDER BY c.id"#,
        held.id,
        everywhere
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Access::default();
    if let ([case], false) = (cases.as_slice(), everywhere) {
        out.only = Some(case.id.clone());
    }
    for case in cases {
        let left_out = (case.llm_policy != HOSTED).then_some(case.llm_policy);
        if left_out != case.left_out {
            sqlx::query!(
                "INSERT INTO core.question_case (question_id, case_id, left_out) VALUES ($1, $2, $3)
                 ON CONFLICT (question_id, case_id) DO UPDATE SET left_out = EXCLUDED.left_out",
                held.id,
                case.id,
                left_out
            )
            .execute(&mut *conn)
            .await?;
        }
        if left_out.is_none() {
            out.open.push(case.id);
        } else {
            out.left_out += 1;
            out.closed |= case.shown;
        }
    }
    Ok(out)
}

/// Notes that something of these cases is in the conversation.
pub async fn show_cases(conn: &mut PgConnection, id: &str, cases: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"INSERT INTO core.question_case (question_id, case_id, shown)
           SELECT $1, id, true FROM core."case" WHERE id = ANY($2)
           ON CONFLICT (question_id, case_id) DO UPDATE SET shown = true"#,
        id,
        cases
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Stores the start of a conversation.
pub async fn open(conn: &mut PgConnection, id: &str, model: &str, conversation: &Conversation) -> Result<()> {
    let opening =
        serde_json::to_value(conversation.opening()).map_err(|e| AskError::Broken(e.to_string()))?;
    sqlx::query!("UPDATE core.question SET opening = $2, model = $3 WHERE id = $1", id, opening, model)
        .execute(&mut *conn)
        .await?;
    insert_messages(conn, id, 0, conversation.messages()).await
}

/// Stores `messages`, of which the first is number `from`.
pub async fn insert_messages(
    conn: &mut PgConnection,
    id: &str,
    from: usize,
    messages: &[Message],
) -> Result<()> {
    for (n, message) in messages.iter().enumerate() {
        let message = serde_json::to_value(message).map_err(|e| AskError::Broken(e.to_string()))?;
        sqlx::query!(
            "INSERT INTO core.question_message (question_id, seq, message) VALUES ($1, $2, $3)",
            id,
            i32::try_from(from + n).unwrap_or(i32::MAX),
            message
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

pub async fn insert_step(conn: &mut PgConnection, id: &str, step: &Step) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO core.question_step (question_id, seq, message, call_id, tool, input, by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        id,
        step.seq,
        step.message,
        step.call_id,
        step.tool,
        step.input,
        step.by
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Locks the file a step read until the step is stored; false when it was deleted meanwhile. Comes before
/// [`hold`], in the order a tombstone delete locks the two.
pub async fn still_there(conn: &mut PgConnection, file: &Outside) -> Result<bool, sqlx::Error> {
    let found = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item WHERE sha256 = $1 AND case_id = $2 AND deleted_at IS NULL FOR SHARE",
        file.sha256,
        file.case_id
    )
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

/// Stores what came of a step, the cases it says something of, and the file whose text it holds.
pub async fn finish_step(
    conn: &mut PgConnection,
    id: &str,
    step: &Step,
    file: Option<&Outside>,
    cases: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE core.question_step SET input = $3, result = $4, error = $5, ran_at = $6
         WHERE question_id = $1 AND seq = $2",
        id,
        step.seq,
        step.input,
        step.result,
        step.error,
        step.ran_at
    )
    .execute(&mut *conn)
    .await?;
    if let Some(file) = file {
        sqlx::query!(
            "INSERT INTO core.question_evidence (question_id, case_id, sha256) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
            id,
            file.case_id,
            file.sha256
        )
        .execute(&mut *conn)
        .await?;
    }
    show_cases(conn, id, cases).await
}

/// The cases of `scope` whose ids are in `result`.
pub fn named_cases(scope: &[String], result: &Value) -> Vec<String> {
    let mut found = Vec::new();
    texts(result, &mut found);
    scope.iter().filter(|id| found.contains(&id.as_str())).cloned().collect()
}

/// How a question ended.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    Done(Answer),
    Failed { class: String, error: String },
    Stopped,
}

/// Ends a question, unless the worker no longer holds it.
pub async fn end(conn: &mut PgConnection, held: &Held, end: &End) -> Result<bool> {
    let (status, class, error, answer) = match end {
        End::Done(answer) => {
            let answer = serde_json::to_value(answer).map_err(|e| AskError::Broken(e.to_string()))?;
            ("done", None, None, Some(answer))
        }
        End::Failed { class, error } => ("failed", Some(class.as_str()), Some(error.as_str()), None),
        End::Stopped => ("stopped", None, None, None),
    };
    let done = sqlx::query!(
        "UPDATE core.question SET status = $3, error_class = $4, error = $5, answer = $6, ended_at = now(),
             claimed_by = NULL
         WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
        held.id,
        held.token,
        status,
        class,
        error,
        answer
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Gives a question back to the queue, for a worker that shuts down.
pub async fn put_back(conn: &mut PgConnection, held: &Held) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE core.question SET status = 'queued', claimed_by = NULL, attempts = attempts - 1
         WHERE id = $1 AND claimed_by = $2 AND status = 'running'",
        held.id,
        held.token
    )
    .execute(conn)
    .await?;
    Ok(())
}
