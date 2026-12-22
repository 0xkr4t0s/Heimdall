//! The optional webhook (CORE-009): new alerts are sent to the operator's phone or chat, through the
//! configured egress route. Off until `HEIMDALL_ALERTS__WEBHOOK_URL` is set.
//!
//! The default worker calls [`push_alerts`] every minute. What is new goes out as one message, which
//! says only how many alerts there are and how bad, because the receiving service reads it; with
//! `webhook_details` it also carries their titles. An alert is delivered at least once: one that a
//! worker took and never finished is taken again after [`LEASE`].

use std::time::Duration as StdDuration;

use heimdall_core::AdapterError;
use heimdall_core::config::{AlertSettings, AlertSeverity, Settings, WebhookFormat};
use heimdall_egress::{
    ROUTE_CHECK_TIMEOUT, ResolvedRoute, build_sdk_http_client, ensure_route_up, route_for,
};
use heimdall_graph::routes::output::pydantic_time;
use heimdall_store::Database;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};

/// Alerts in one message.
const BATCH: i64 = 20;
/// An older alert is no longer news to a phone: setting up a webhook doesn't send the past.
const MAX_AGE: Duration = Duration::DAY;
/// Tries before an alert is left to the inbox.
const MAX_ATTEMPTS: i32 = 10;
/// How long a worker has to deliver what it took.
const LEASE: Duration = Duration::minutes(2);
const TIMEOUT: StdDuration = StdDuration::from_secs(20);
/// ntfy takes 4,096 bytes and Telegram 4,096 characters.
const MAX_TEXT: usize = 4000;

/// The configured webhook.
pub struct Webhook {
    settings: AlertSettings,
    url: reqwest::Url,
    route: ResolvedRoute,
    client: reqwest::Client,
}

/// An alert on its way out.
#[derive(Debug)]
struct Outgoing {
    id: String,
    kind: String,
    severity: String,
    title: String,
    ts: OffsetDateTime,
}

impl Webhook {
    /// The webhook in the settings; `None` when no address is set.
    pub fn from_settings(settings: &Settings) -> Result<Option<Self>, AdapterError> {
        let alerts = &settings.alerts;
        // `.env` files leave a setting empty to say it isn't set.
        let Some(url) = alerts.webhook_url.as_ref().map(|u| u.expose().trim()).filter(|u| !u.is_empty())
        else {
            return Ok(None);
        };
        // The address is a secret, so no message repeats it.
        let url = reqwest::Url::parse(url)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
            .ok_or_else(|| {
                AdapterError::not_configured("HEIMDALL_ALERTS__WEBHOOK_URL must be an http or https address")
            })?;
        if alerts.webhook_format == WebhookFormat::Telegram && chat_id(alerts).is_none() {
            return Err(AdapterError::not_configured(
                "HEIMDALL_ALERTS__TELEGRAM_CHAT_ID is not set: Telegram needs the chat to write to",
            ));
        }
        let route = route_for(settings, &alerts.webhook_route)?;
        // No redirects: an alert goes to the configured address or nowhere.
        let client = build_sdk_http_client(&route, TIMEOUT)?;
        Ok(Some(Self { settings: alerts.clone(), url, route, client }))
    }

    /// Sends one message about these alerts. Nothing is sent when the egress route is down.
    async fn send(&self, alerts: &[Outgoing]) -> Result<(), AdapterError> {
        ensure_route_up(&self.route, ROUTE_CHECK_TIMEOUT).await?;
        let worst = worst(alerts);
        let text = self.text(alerts);
        let mut request = self.client.post(self.url.clone());
        if let Some(token) =
            self.settings.webhook_token.as_ref().map(|t| t.expose().trim()).filter(|t| !t.is_empty())
        {
            request = request.bearer_auth(token);
        }
        request = match self.settings.webhook_format {
            WebhookFormat::Ntfy => {
                let priority = match worst {
                    AlertSeverity::Info => "3",
                    AlertSeverity::Warning => "4",
                    AlertSeverity::Critical => "5",
                };
                request.header("Title", "Heimdall").header("Priority", priority).body(text)
            }
            WebhookFormat::Telegram => {
                request.json(&json!({"chat_id": chat_id(&self.settings), "text": text}))
            }
            WebhookFormat::Json => {
                let mut body = json!({"text": text, "severity": worst.as_str(), "count": alerts.len()});
                if self.settings.webhook_details {
                    body["alerts"] = alerts.iter().map(Outgoing::json).collect();
                }
                request.json(&body)
            }
        };
        let answer = tokio::time::timeout(2 * TIMEOUT, request.send())
            .await
            .map_err(|_| AdapterError::timeout("the webhook took too long"))?
            .map_err(|e| {
                if e.is_timeout() {
                    AdapterError::timeout("the webhook didn't answer in time")
                } else {
                    AdapterError::source_unavailable(format!("webhook: {}", e.without_url()))
                }
            })?;
        let status = answer.status();
        if !status.is_success() {
            return Err(AdapterError::source_unavailable(format!("the webhook answered {status}")));
        }
        Ok(())
    }

    fn text(&self, alerts: &[Outgoing]) -> String {
        let critical = alerts.iter().filter(|a| a.severity == "critical").count();
        let mut text = match alerts.len() {
            1 => "1 new alert".to_owned(),
            n => format!("{n} new alerts"),
        };
        if critical > 0 {
            text.push_str(&format!(", {critical} critical"));
        }
        if self.settings.webhook_details {
            for a in alerts {
                text.push_str(&format!("\n[{}] {}", a.severity, a.title.replace(['\r', '\n'], " ")));
            }
        }
        if text.len() > MAX_TEXT {
            text.truncate(text.floor_char_boundary(MAX_TEXT));
            text.push('…');
        }
        text
    }
}

impl Outgoing {
    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "severity": self.severity,
            "title": self.title,
            "ts": pydantic_time(self.ts),
        })
    }
}

fn chat_id(settings: &AlertSettings) -> Option<&str> {
    settings.telegram_chat_id.as_deref().map(str::trim).filter(|c| !c.is_empty())
}

fn worst(alerts: &[Outgoing]) -> AlertSeverity {
    let has = |s: AlertSeverity| alerts.iter().any(|a| a.severity == s.as_str());
    [AlertSeverity::Critical, AlertSeverity::Warning].into_iter().find(|s| has(*s)).unwrap_or_default()
}

/// How long to wait after the `attempts`th try: 2, 4, 8 … minutes, an hour at most.
fn retry_after(attempts: i32) -> Duration {
    let minutes = 1_i64 << u32::try_from(attempts).unwrap_or(0).min(6);
    Duration::minutes(minutes.min(60))
}

/// Sends the alerts that are new, and returns how many went out. A delivery that fails is tried again
/// later, with the reason kept on the alert, which stays in the inbox either way.
pub async fn push_alerts(db: &Database, settings: &Settings, now: OffsetDateTime) -> crate::Result<usize> {
    let min = settings.alerts.webhook_min_severity;
    let severities: Vec<String> = [AlertSeverity::Info, AlertSeverity::Warning, AlertSeverity::Critical]
        .into_iter()
        .filter(|s| *s >= min)
        .map(|s| s.as_str().to_owned())
        .collect();
    let webhook = match Webhook::from_settings(settings) {
        Ok(Some(webhook)) => webhook,
        Ok(None) => return Ok(0),
        Err(error) => {
            // The operator should see it on the alerts, not only in the log.
            sqlx::query!(
                "UPDATE monitors.alert SET push_error = $1 WHERE seen_at IS NULL AND pushed_at IS NULL \
                 AND ts > $2 AND severity = ANY($3::text[]) AND push_error IS DISTINCT FROM $1",
                error.to_string(),
                now - MAX_AGE,
                &severities
            )
            .execute(db.pool())
            .await?;
            tracing::warn!(module = "monitors", %error, "alerts.webhook_not_configured");
            return Ok(0);
        }
    };
    // The lease also names this delivery: an alert raised again meanwhile no longer has it.
    let lease = now + LEASE;
    let mut taken = sqlx::query!(
        "UPDATE monitors.alert a SET push_attempts = push_attempts + 1, push_after = $2 \
         WHERE id IN (SELECT id FROM monitors.alert WHERE seen_at IS NULL AND pushed_at IS NULL AND ts > $3 \
                        AND push_attempts < $4 AND push_after <= $1 AND severity = ANY($5::text[]) \
                      ORDER BY ts, id LIMIT $6 FOR UPDATE SKIP LOCKED) \
         RETURNING id, kind, severity, title, ts, push_attempts",
        now,
        lease,
        now - MAX_AGE,
        MAX_ATTEMPTS,
        &severities,
        BATCH
    )
    .fetch_all(db.pool())
    .await?;
    if taken.is_empty() {
        return Ok(0);
    }
    taken.sort_by(|a, b| (a.ts, &a.id).cmp(&(b.ts, &b.id)));
    let ids: Vec<String> = taken.iter().map(|a| a.id.clone()).collect();
    let after: Vec<OffsetDateTime> = taken.iter().map(|a| now + retry_after(a.push_attempts)).collect();
    let alerts: Vec<Outgoing> = taken
        .into_iter()
        .map(|a| Outgoing { id: a.id, kind: a.kind, severity: a.severity, title: a.title, ts: a.ts })
        .collect();
    match webhook.send(&alerts).await {
        Ok(()) => {
            sqlx::query!(
                "UPDATE monitors.alert SET pushed_at = $3, push_error = NULL \
                 WHERE id = ANY($1::text[]) AND push_after = $2",
                &ids,
                lease,
                now
            )
            .execute(db.pool())
            .await?;
            tracing::info!(module = "monitors", alerts = ids.len(), "alerts.pushed");
            Ok(ids.len())
        }
        Err(error) => {
            sqlx::query!(
                "UPDATE monitors.alert a SET push_error = $4, push_after = t.after \
                 FROM unnest($1::text[], $2::timestamptz[]) AS t(id, after) \
                 WHERE a.id = t.id AND a.push_after = $3",
                &ids,
                &after,
                lease,
                error.to_string()
            )
            .execute(db.pool())
            .await?;
            tracing::warn!(module = "monitors", alerts = ids.len(), %error, "alerts.push_failed");
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core009_retries_wait_longer_up_to_an_hour() {
        assert_eq!([1, 2, 5, 6, 10].map(|n| retry_after(n).whole_minutes()), [2, 4, 32, 60, 60]);
    }
}
