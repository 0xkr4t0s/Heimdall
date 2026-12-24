//! The AI spend ledger and its caps (AI-011), ported from `heimdall/ai/ledger.py`.
//!
//! Every call a run makes to a provider is a row of `core.ai_usage`: who asked (case, job, run or question,
//! adapter), which model answered, and the tokens it counted. The row is written *before* the
//! provider is called, holding an estimate of the prompt ([`reserve`]), and settled with the
//! provider's own numbers after ([`settle`]). So a call that was in flight when a worker died still
//! counts, and the caps hold across restarts: they are sums over this table, never a counter in
//! memory.
//!
//! Caps are per case (all time) and per UTC day (all cases). They count hosted calls only. A cap is
//! in tokens (input plus output) or in US dollars; dollars need a price for the model, and a dollar
//! cap with no price for the model refuses the call rather than letting it through uncounted.
//! Checking and reserving happen under one advisory lock, so parallel runs can't each slip under
//! the same cap. A job can have a limit of its own (`jobs.job.max_cost_micros`, CORE-016), in dollars.
//! A call on one of the operator's subscriptions (AI-014) counts its tokens like any
//! hosted call and costs nothing, so only the token caps hold it back. One to another company's API
//! (AI-017) costs what the provider says it charged, else what the price table makes of it.

use heimdall_core::config::AiSettings;
use heimdall_core::sound::Sound;
use heimdall_store::sqlx::{self, PgConnection};
use serde_json::{Value, json};
use time::{OffsetDateTime, Time};

use crate::limits::{MICROS, SpendLimits, TokenPrice, job_refusal, refusal};
use crate::plans::{Billing, PlanId};
use crate::prompts::RenderedPrompt;
use crate::types::Usage;

pub const SETTING_KEY: &str = "ai.spend";
/// What a call on a subscription costs beyond the plan itself.
const FREE: TokenPrice = TokenPrice { input: 0.0, output: 0.0 };
/// "AISP": one ledger, one lock for check-and-reserve.
const LOCK_KEY: i64 = 0x4149_5350;
/// Cautious, as the Ollama provider counts: English runs nearer 4.
pub const CHARS_PER_TOKEN: i64 = 3;
/// Claude's rule of thumb for an image: width x height / 750.
pub const PIXELS_PER_IMAGE_TOKEN: i64 = 750;

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    /// A spend cap would be crossed; the provider was not called. Not retried.
    #[error("{0}")]
    SpendCapReached(String),
    /// The limits saved in Settings don't validate (Python raised a `ValidationError`).
    #[error("the AI spend limits saved in Settings are not valid")]
    BadStoredLimits,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Where the limits in force come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsSource {
    Settings,
    Environment,
}

impl LimitsSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Environment => "environment",
        }
    }
}

/// What the ledger holds for a case, a day or some jobs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub images: i64,
    pub image_tokens: i64,
    /// Input + output of hosted calls: what the token caps count.
    pub hosted_tokens: i64,
    pub local_tokens: i64,
    pub cost_micros: i64,
    /// Hosted calls with no price known, missing from the cost.
    pub unpriced_calls: i64,
    /// In flight, or cut off by a worker that died: counted at their estimate.
    pub pending_calls: i64,
}

impl Totals {
    pub fn cost_usd(&self) -> f64 {
        self.cost_micros as f64 / MICROS as f64
    }

    /// `as_dict`, in its key order, as the routes write it (`UsageTotals`).
    pub fn to_json(&self) -> String {
        crate::pydantic::Obj::new()
            .int("calls", self.calls)
            .int("input_tokens", self.input_tokens)
            .int("output_tokens", self.output_tokens)
            .int("images", self.images)
            .int("image_tokens", self.image_tokens)
            .int("hosted_tokens", self.hosted_tokens)
            .int("local_tokens", self.local_tokens)
            .raw("cost_usd", &crate::pydantic::float(self.cost_usd()))
            .int("unpriced_calls", self.unpriced_calls)
            .int("pending_calls", self.pending_calls)
            .finish()
    }

    /// `as_dict`, as a JSON value.
    pub fn to_value(&self) -> Value {
        json!({
            "calls": self.calls,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "images": self.images,
            "image_tokens": self.image_tokens,
            "hosted_tokens": self.hosted_tokens,
            "local_tokens": self.local_tokens,
            "cost_usd": self.cost_usd(),
            "unpriced_calls": self.unpriced_calls,
            "pending_calls": self.pending_calls,
        })
    }
}

/// Midnight UTC of `now`: the day cap's window.
pub fn day_start(now: OffsetDateTime) -> OffsetDateTime {
    now.to_offset(time::UtcOffset::UTC).replace_time(Time::MIDNIGHT)
}

/// Midnight UTC today.
pub fn today_start() -> OffsetDateTime {
    day_start(OffsetDateTime::now_utc())
}

/// What the ledger holds for a case, since a time, or for some jobs (each filter optional).
pub async fn totals(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    since: Option<OffsetDateTime>,
    job_ids: Option<&[String]>,
) -> Result<Totals, sqlx::Error> {
    let row = sqlx::query!(
        r#"SELECT count(*)::bigint AS "calls!",
                  coalesce(sum(input_tokens), 0)::bigint AS "input_tokens!",
                  coalesce(sum(output_tokens), 0)::bigint AS "output_tokens!",
                  coalesce(sum(images), 0)::bigint AS "images!",
                  coalesce(sum(image_tokens), 0)::bigint AS "image_tokens!",
                  coalesce(sum(input_tokens + output_tokens) FILTER (WHERE hosted), 0)::bigint AS "hosted_tokens!",
                  coalesce(sum(input_tokens + output_tokens) FILTER (WHERE NOT hosted), 0)::bigint AS "local_tokens!",
                  coalesce(sum(cost_micros), 0)::bigint AS "cost_micros!",
                  (count(*) FILTER (WHERE hosted AND cost_micros IS NULL))::bigint AS "unpriced_calls!",
                  (count(*) FILTER (WHERE pending))::bigint AS "pending_calls!"
           FROM core.ai_usage
           WHERE ($1::text IS NULL OR case_id = $1)
             AND ($2::timestamptz IS NULL OR ts >= $2)
             AND ($3::text[] IS NULL OR job_id = ANY($3))"#,
        case_id,
        since,
        job_ids,
    )
    .fetch_one(conn)
    .await?;
    Ok(Totals {
        calls: row.calls,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        images: row.images,
        image_tokens: row.image_tokens,
        hosted_tokens: row.hosted_tokens,
        local_tokens: row.local_tokens,
        cost_micros: row.cost_micros,
        unpriced_calls: row.unpriced_calls,
        pending_calls: row.pending_calls,
    })
}

/// (prompt tokens, of which images) for text of `chars` characters and images of these sizes.
pub fn estimate_tokens(chars: i64, image_sizes: &[(u32, u32)]) -> (i64, i64) {
    let image_tokens: i64 = image_sizes
        .iter()
        .map(|(w, h)| ceil_div(i64::from(*w) * i64::from(*h), PIXELS_PER_IMAGE_TOKEN))
        .sum();
    (ceil_div(chars, CHARS_PER_TOKEN) + image_tokens, image_tokens)
}

fn ceil_div(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// What a second of sound counts for: Gemini's figure, the highest of the providers that take it.
const TOKENS_PER_SOUND_SECOND: f64 = 32.0;

/// (prompt tokens, of which images), before the provider has counted them. Characters are code
/// points, as Python's `len` counts them: system, user and the labels of pictures and recordings.
pub fn estimate_input_tokens(prompt: &RenderedPrompt) -> (i64, i64) {
    let count = |s: &str| s.chars().count() as i64;
    let chars = count(&prompt.system)
        + count(&prompt.user)
        + prompt.images.iter().map(|i| count(i.label())).sum::<i64>()
        + prompt.sounds.iter().map(|s| count(s.label())).sum::<i64>();
    let sizes: Vec<(u32, u32)> = prompt.images.iter().map(|i| (i.width(), i.height())).collect();
    let (tokens, image_tokens) = estimate_tokens(chars, &sizes);
    let heard: f64 = prompt.sounds.iter().map(Sound::seconds).sum();
    #[allow(clippy::cast_possible_truncation)] // a few hours at most
    let sound_tokens = (heard * TOKENS_PER_SOUND_SECOND).ceil() as i64;
    (tokens + sound_tokens, image_tokens)
}

/// The limits saved in Settings, whole; without any, the environment's (`HEIMDALL_AI__CAP_*`).
pub async fn load_limits(
    conn: &mut PgConnection,
    ai: &AiSettings,
) -> Result<(SpendLimits, LimitsSource), LedgerError> {
    let row = sqlx::query_scalar!(
        r#"SELECT value::text AS "value!" FROM core.setting WHERE key = $1"#,
        SETTING_KEY
    )
    .fetch_optional(conn)
    .await?;
    match row {
        None => Ok((SpendLimits::from_env(ai), LimitsSource::Environment)),
        Some(text) => SpendLimits::from_stored(&text)
            .map(|limits| (limits, LimitsSource::Settings))
            .ok_or(LedgerError::BadStoredLimits),
    }
}

pub async fn save_limits(conn: &mut PgConnection, limits: &SpendLimits) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO core.setting (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        SETTING_KEY,
        limits.to_value(),
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Forget the saved limits; whether there were any.
pub async fn clear_limits(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM core.setting WHERE key = $1", SETTING_KEY).execute(conn).await?;
    Ok(done.rows_affected() > 0)
}

/// The provider is one of the operator's subscriptions.
fn on_a_plan(provider: &str) -> bool {
    PlanId::parse(provider).is_some_and(|id| id.plan().billing == Billing::Subscription)
}

/// The limits as they hold for a model of this provider.
fn limits_at(limits: SpendLimits, provider: &str, model: &str) -> SpendLimits {
    match PlanId::parse(provider).map(|id| id.plan().billing) {
        Some(Billing::Subscription) => limits.on_a_plan(),
        Some(Billing::PerToken) => limits.for_api_model(model),
        None => limits,
    }
}

/// Who is asking, for the ledger row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// None for a question across cases: only the caps of the day hold it back.
    pub case_id: Option<String>,
    pub job_id: Option<String>,
    pub run_id: Option<String>,
    /// The question it is made for (AI-015).
    pub question_id: Option<String>,
    pub adapter: String,
    pub provider: String,
    pub model: String,
    pub hosted: bool,
}

/// About what a call's prompt will be billed as, before the provider has counted it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Estimate {
    pub input_tokens: i64,
    /// Of which pictures.
    pub image_tokens: i64,
    pub images: u32,
}

impl Estimate {
    pub fn of(prompt: &RenderedPrompt) -> Self {
        let (input_tokens, image_tokens) = estimate_input_tokens(prompt);
        let images = u32::try_from(prompt.images.len()).unwrap_or(u32::MAX);
        Self { input_tokens, image_tokens, images }
    }
}

/// Check the caps and write the call's row with an estimate of its prompt, in one step. Fails with
/// [`LedgerError::SpendCapReached`] when a hosted call would cross a cap. Call it in a
/// transaction, and commit before calling the provider, so the reservation outlives the worker.
pub async fn reserve(
    conn: &mut PgConnection,
    ai: &AiSettings,
    call: &Call,
    prompt: &RenderedPrompt,
) -> Result<i64, LedgerError> {
    reserve_estimate(conn, ai, call, &prompt.id, Estimate::of(prompt)).await
}

/// [`reserve`] for a call whose prompt isn't one [`RenderedPrompt`]: a turn of a conversation.
pub async fn reserve_estimate(
    conn: &mut PgConnection,
    ai: &AiSettings,
    call: &Call,
    prompt_id: &str,
    estimate: Estimate,
) -> Result<i64, LedgerError> {
    let (limits, _) = load_limits(conn, ai).await?;
    let Estimate { input_tokens, image_tokens, images } = estimate;
    let on_a_plan = on_a_plan(&call.provider);
    let limits = limits_at(limits, &call.provider, &call.model);
    let price = if on_a_plan {
        Some(FREE)
    } else if call.hosted {
        limits.price_for(&call.model)
    } else {
        None
    };
    if call.hosted && limits.capped() {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *conn).await?;
        let case = match &call.case_id {
            Some(id) => totals(conn, Some(id), None, None).await?,
            None => Totals::default(),
        };
        let day = totals(conn, None, Some(today_start()), None).await?;
        if let Some(why) = refusal(&limits, &case, &day, &call.model, input_tokens) {
            return Err(LedgerError::SpendCapReached(why));
        }
    }
    if call.hosted
        && let Some(job_id) = &call.job_id
        && let Some(max) = job_limit(conn, job_id).await?
    {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", LOCK_KEY).execute(&mut *conn).await?;
        let spent = totals(conn, None, None, Some(std::slice::from_ref(job_id))).await?.cost_micros;
        if let Some(why) = job_refusal(max, spent, price, &call.model, input_tokens) {
            return Err(LedgerError::SpendCapReached(why));
        }
    }
    let images = i32::try_from(images).unwrap_or(i32::MAX);
    let id = sqlx::query_scalar!(
        "INSERT INTO core.ai_usage (case_id, job_id, run_id, adapter, provider, model, prompt, hosted, images,
                                    image_tokens, input_tokens, output_tokens, cost_micros, pending, question_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 0, $12, true, $13)
         RETURNING id",
        call.case_id,
        call.job_id,
        call.run_id,
        call.adapter,
        call.provider,
        call.model,
        prompt_id,
        call.hosted,
        images,
        image_tokens,
        input_tokens,
        price.map(|p| p.micros(input_tokens, 0)),
        call.question_id,
    )
    .fetch_one(conn)
    .await?;
    Ok(id)
}

/// The most the job's hosted calls may cost, when whoever started it set a limit.
async fn job_limit(conn: &mut PgConnection, job_id: &str) -> Result<Option<i64>, sqlx::Error> {
    let row = sqlx::query_scalar!("SELECT max_cost_micros FROM jobs.job WHERE id = $1", job_id)
        .fetch_optional(conn)
        .await?;
    Ok(row.flatten())
}

/// Replace the estimate with what the provider counted. Without `usage` (the provider answered but
/// gave no numbers) the estimate stands. The price is the answering model's, else the price of the
/// model that was asked.
pub async fn settle(
    conn: &mut PgConnection,
    ai: &AiSettings,
    row_id: i64,
    model: Option<&str>,
    usage: Option<&Usage>,
) -> Result<(), LedgerError> {
    let Some(row) = sqlx::query!(
        "SELECT provider, model, hosted, image_tokens, input_tokens, output_tokens FROM core.ai_usage WHERE id = $1",
        row_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(());
    };
    let asked = row.model.clone();
    let mut answered = row.model;
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        answered = model.chars().take(120).collect();
    }
    let (mut image_tokens, mut input_tokens, mut output_tokens) =
        (row.image_tokens, row.input_tokens, row.output_tokens);
    if let Some(usage) = usage {
        if let Some(n) = usage.input_tokens {
            input_tokens = n;
            image_tokens = image_tokens.min(n);
        }
        if let Some(n) = usage.output_tokens {
            output_tokens = n;
        }
    }
    let mut cost: Option<i64> = None;
    let reprice = row.hosted;
    if on_a_plan(&row.provider) {
        cost = Some(0);
    } else if let Some(charged) = usage.and_then(|u| u.cost_micros).filter(|_| reprice) {
        cost = Some(charged);
    } else if reprice {
        let (limits, _) = load_limits(conn, ai).await?;
        let limits = limits_at(limits, &row.provider, &asked);
        cost = limits
            .price_for(&answered)
            .or_else(|| limits.price_for(&asked))
            .map(|p| p.micros(input_tokens, output_tokens));
    }
    sqlx::query!(
        "UPDATE core.ai_usage
         SET model = $2, image_tokens = $3, input_tokens = $4, output_tokens = $5,
             cost_micros = CASE WHEN $6 THEN $7 ELSE cost_micros END, pending = false
         WHERE id = $1",
        row_id,
        answered,
        image_tokens,
        input_tokens,
        output_tokens,
        reprice,
        cost,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Drop a reservation whose call never reached the model (route down, timeout, bad key).
pub async fn release(conn: &mut PgConnection, row_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM core.ai_usage WHERE id = $1 AND pending", row_id).execute(conn).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_round_up() {
        assert_eq!(estimate_tokens(0, &[]), (0, 0));
        assert_eq!(estimate_tokens(1, &[]), (1, 0));
        assert_eq!(estimate_tokens(3, &[]), (1, 0));
        assert_eq!(estimate_tokens(4, &[(10, 75)]), (3, 1));
        assert_eq!(estimate_tokens(0, &[(1000, 750), (1, 1)]), (1001, 1001));
    }

    #[test]
    fn day_start_is_midnight_utc() {
        let now = time::macros::datetime!(2026-12-18 23:30 -02:00);
        assert_eq!(day_start(now), time::macros::datetime!(2026-12-19 0:00 UTC));
    }
}
