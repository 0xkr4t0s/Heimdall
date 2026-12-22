//! What a session may cost: dollars and minutes for the whole investigation (AI-012, ADR-0049), in
//! place of the rounds, tool calls and tokens that bound an investigation in rounds.
//!
//! Dollars are the AI spend ledger's (AI-011) for every job of the investigation. A hosted call the
//! ledger has no price for is counted at the price of the session's model, and without that price the
//! budget can't be kept, so nothing runs. Minutes are those in which a run of the investigation was
//! going, a tool's or the agent's, and overlapping ones count once. Waiting for the operator is free, also
//! in a run that has paused for them (a CAPTCHA).

use heimdall_ai::ledger;
use heimdall_ai::limits::MICROS;
use heimdall_core::config::Settings;
use heimdall_geoint_types::WaitReason;
use sqlx::PgConnection;

use crate::runtime::{Result, internal};

/// From this share of a budget on, the model is told to come to an end.
const NEARLY: f64 = 0.8;

/// What an investigation's sessions have used and may use.
#[derive(Debug, Clone, PartialEq)]
pub struct Spend {
    pub usd: f64,
    pub minutes: f64,
    pub max_usd: f64,
    pub max_minutes: i32,
    /// The session's model, when it has no price.
    pub unpriced: Option<String>,
}

impl Spend {
    /// Why the investigation can't go on.
    pub fn exhausted(&self) -> Option<(WaitReason, String)> {
        if let Some(model) = &self.unpriced {
            return Some((
                WaitReason::BudgetUsd,
                format!("no price is set for {model}, so its cost can't be counted; add it in Settings"),
            ));
        }
        if self.usd >= self.max_usd {
            let detail = format!("${:.2} of ${:.2} used", self.usd, self.max_usd);
            return Some((WaitReason::BudgetUsd, detail));
        }
        if self.minutes >= f64::from(self.max_minutes) {
            let detail = format!("{:.0} of {} minutes used", self.minutes.floor(), self.max_minutes);
            return Some((WaitReason::BudgetMinutes, detail));
        }
        None
    }

    /// What the model is told with each set of results.
    pub fn line(&self) -> String {
        let mut line = format!(
            "Budget: ${:.2} of ${:.2} and {:.0} of {} minutes used.",
            self.usd, self.max_usd, self.minutes, self.max_minutes
        );
        if self.usd >= self.max_usd * NEARLY || self.minutes >= f64::from(self.max_minutes) * NEARLY {
            line.push_str(" It is nearly used up: come to your conclusion now.");
        }
        line
    }
}

/// What the investigation has used, for a session with `model`.
pub async fn spend(
    conn: &mut PgConnection,
    settings: &Settings,
    investigation_id: &str,
    model: &str,
) -> Result<Spend> {
    let set = sqlx::query!(
        "SELECT max_usd, max_minutes FROM geoint.session_budget WHERE investigation_id = $1",
        investigation_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (max_usd, max_minutes) = set.map_or((None, None), |s| (s.max_usd, s.max_minutes));
    let cost = sqlx::query!(
        r#"SELECT coalesce(sum(u.cost_micros), 0)::bigint AS "micros!",
                  coalesce(sum(u.input_tokens) FILTER (WHERE u.hosted AND u.cost_micros IS NULL), 0)::bigint
                      AS "input!",
                  coalesce(sum(u.output_tokens) FILTER (WHERE u.hosted AND u.cost_micros IS NULL), 0)::bigint
                      AS "output!"
           FROM core.ai_usage u JOIN jobs.job j ON j.id = u.job_id WHERE j.investigation_id = $1"#,
        investigation_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let minutes = sqlx::query_scalar!(
        r#"WITH status AS (
               SELECT e.run_id, e.ts, e.payload->>'status' AS status,
                      lead(e.ts) OVER (PARTITION BY e.run_id ORDER BY e.id) AS until
               FROM jobs.run_event e JOIN jobs.job j ON j.id = e.job_id
               WHERE j.investigation_id = $1 AND e.type = 'run_status'
           ), waited AS (
               SELECT run_id, range_agg(tstzrange(ts, greatest(ts, coalesce(until, now())))) AS during
               FROM status WHERE status = 'needs_human' GROUP BY run_id
           )
           SELECT coalesce(extract(epoch FROM sum(upper(busy) - lower(busy))) / 60, 0)::float8 AS "minutes!"
           FROM (
               SELECT unnest(range_agg(
                   tstzmultirange(tstzrange(
                       r.started_at, greatest(r.started_at, coalesce(r.finished_at, now()))))
                   - coalesce(w.during, '{}'::tstzmultirange))) AS busy
               FROM jobs.adapter_run r JOIN jobs.job j ON j.id = r.job_id
               LEFT JOIN waited w ON w.run_id = r.id
               WHERE j.investigation_id = $1 AND r.started_at IS NOT NULL
           ) t"#,
        investigation_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let (limits, _) = ledger::load_limits(&mut *conn, &settings.ai).await.map_err(internal)?;
    let price = limits.price_for(model);
    let unpriced = price.map_or(0, |p| p.micros(cost.input, cost.output));
    Ok(Spend {
        usd: (cost.micros + unpriced) as f64 / MICROS as f64,
        minutes,
        max_usd: max_usd.unwrap_or(settings.geoint.session_max_usd),
        max_minutes: max_minutes
            .unwrap_or_else(|| i32::try_from(settings.geoint.session_max_minutes).unwrap_or(i32::MAX)),
        unpriced: price.is_none().then(|| model.to_owned()),
    })
}

/// The same for an investigation that has had a session, by its newest one's model. `None` for one that
/// runs in rounds.
pub async fn of_investigation(
    conn: &mut PgConnection,
    settings: &Settings,
    investigation_id: &str,
) -> Result<Option<Spend>> {
    let model = sqlx::query_scalar!(
        "SELECT model FROM geoint.session WHERE investigation_id = $1 ORDER BY id DESC LIMIT 1",
        investigation_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    match model {
        Some(model) => spend(conn, settings, investigation_id, &model).await.map(Some),
        None => Ok(None),
    }
}

/// What an investigation in rounds may still spend, when someone set an amount for it: a rule that started
/// it (CORE-016), or the operator. `None` without one: then its rounds, tool calls and tokens bound it.
/// Only a hosted model needs a price.
pub async fn of_rounds(
    conn: &mut PgConnection,
    settings: &Settings,
    investigation_id: &str,
    hosted: bool,
) -> Result<Option<Spend>> {
    let set = sqlx::query_scalar!(
        "SELECT max_usd FROM geoint.session_budget WHERE investigation_id = $1",
        investigation_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if set.is_none() {
        return Ok(None);
    }
    let mut spend = spend(conn, settings, investigation_id, &settings.ai.model).await?;
    if !hosted {
        spend.unpriced = None;
    }
    // Minutes bound sessions only.
    spend.max_minutes = i32::MAX;
    Ok(Some(spend))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spent(usd: f64, minutes: f64) -> Spend {
        Spend { usd, minutes, max_usd: 5.0, max_minutes: 60, unpriced: None }
    }

    #[test]
    fn ai012_a_budget_ends_at_its_limit() {
        assert_eq!(spent(4.99, 59.9).exhausted(), None);
        let (reason, detail) = spent(5.0, 0.0).exhausted().unwrap();
        assert_eq!((reason, detail.as_str()), (WaitReason::BudgetUsd, "$5.00 of $5.00 used"));
        let (reason, detail) = spent(0.0, 60.4).exhausted().unwrap();
        assert_eq!((reason, detail.as_str()), (WaitReason::BudgetMinutes, "60 of 60 minutes used"));
    }

    #[test]
    fn ai012_a_model_without_a_price_has_no_budget() {
        let spend = Spend { unpriced: Some("claude-x".to_owned()), ..spent(0.0, 0.0) };
        assert!(spend.exhausted().unwrap().1.starts_with("no price is set for claude-x"));
    }

    #[test]
    fn ai012_the_model_hears_when_to_end() {
        assert_eq!(spent(1.234, 7.2).line(), "Budget: $1.23 of $5.00 and 7 of 60 minutes used.");
        assert!(spent(4.0, 1.0).line().contains("nearly used up"));
        assert!(spent(0.0, 48.0).line().contains("nearly used up"));
    }
}
