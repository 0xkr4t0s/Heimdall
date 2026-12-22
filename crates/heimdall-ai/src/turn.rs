//! One turn of a conversation, within the spend caps and written to the ledger (AI-011, AI-012).

use heimdall_core::config::AiSettings;
use heimdall_core::errors::ErrorClass;
use heimdall_store::Database;
use heimdall_store::sqlx;
use time::OffsetDateTime;

use crate::claude_models::cache_read_per_mille;
use crate::conversation::Conversation;
use crate::ledger::{self, Call, LedgerError};
use crate::provider::LlmProvider;
use crate::reply::{Turn, TurnOptions};
use crate::types::{AiError, AiErrorClass};

/// Who a turn is for, for its ledger row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// None for a question across cases.
    pub case_id: Option<String>,
    pub job_id: Option<String>,
    pub run_id: Option<String>,
    /// The question it is a turn of (AI-015).
    pub question_id: Option<String>,
    pub adapter: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// The provider's error, or a spend cap that would be crossed (`SpendCapReached`).
    #[error(transparent)]
    Ai(#[from] AiError),
    /// The ledger can't be read or written. When this comes after the model answered, the conversation
    /// has the turn and its row still holds the estimate.
    #[error(transparent)]
    Ledger(LedgerError),
}

impl From<LedgerError> for TurnError {
    fn from(e: LedgerError) -> Self {
        match e {
            LedgerError::SpendCapReached(why) => Self::Ai(AiError::spend_cap_reached(why)),
            e => Self::Ledger(e),
        }
    }
}

impl From<sqlx::Error> for TurnError {
    fn from(e: sqlx::Error) -> Self {
        Self::Ledger(e.into())
    }
}

/// Ask the model for its next turn. The caps are checked and the turn's row is written before anything
/// is sent; the row is settled with what the turn cost, also when its answer was thrown away, and taken
/// out again when the model was never reached.
///
/// To stop a turn, drop the future: the request ends with it, the conversation stays as it was and the
/// row keeps its estimate, as for a worker that died. The caller reads the case's LLM policy before each
/// turn, stores the conversation after it, and limits how long a turn may take.
pub async fn take_turn(
    db: &Database,
    ai: &AiSettings,
    caller: &Caller,
    provider: &dyn LlmProvider,
    conversation: &mut Conversation,
    options: TurnOptions<'_>,
) -> Result<Turn, TurnError> {
    let call = Call {
        case_id: caller.case_id.clone(),
        job_id: caller.job_id.clone(),
        run_id: caller.run_id.clone(),
        question_id: caller.question_id.clone(),
        adapter: caller.adapter.clone(),
        provider: provider.name().as_str().to_owned(),
        model: provider.model().to_owned(),
        hosted: provider.hosted(),
    };
    let estimate = conversation.estimate(OffsetDateTime::now_utc(), cache_read_per_mille(provider.model()));
    let mut tx = db.begin().await?;
    let row_id = ledger::reserve_estimate(&mut tx, ai, &call, conversation.prompt_id(), estimate).await?;
    tx.commit().await?;

    let answer = provider.converse(conversation, options).await;

    let mut tx = db.begin().await?;
    match &answer {
        Ok(turn) => {
            ledger::settle(&mut tx, ai, row_id, Some(&turn.provenance.model), Some(&turn.usage)).await?;
        }
        Err(e) if e.usage.is_some() || e.class == AiErrorClass::Adapter(ErrorClass::ParseError) => {
            ledger::settle(&mut tx, ai, row_id, None, e.usage.as_ref()).await?;
        }
        Err(_) => ledger::release(&mut tx, row_id).await?,
    }
    tx.commit().await?;
    Ok(answer?)
}
