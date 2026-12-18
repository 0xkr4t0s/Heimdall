//! Sends the recorded requests to a server and holds each answer against the recorded one.

use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::compare::{Answer, Difference, compare};
use crate::json::Json;
use crate::recording::{Exchange, Recording, RequestBody};
use crate::totp::{BadSecret, Totp};
use crate::vars::{Kind, Token, Vars, tokens, urlencode};

/// A replay that can't start.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("the base URL must be http(s)://host[:port] with no path: {0}")]
    BaseUrl(String),
    #[error(transparent)]
    Totp(#[from] BadSecret),
    #[error("the HTTP client could not be built: {0}")]
    Client(String),
}

/// One replay of a recording against a base URL.
///
/// The server must be in the state the recording starts from (crate docs, "The server under test").
#[derive(Debug, Clone)]
pub struct Replay {
    recording: Recording,
    base_url: String,
    totp: Option<Totp>,
    poll_timeout: Duration,
    poll_interval: Duration,
    request_timeout: Duration,
}

/// How one exchange went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The answer is the recorded one.
    Same,
    Differs(Vec<Difference>),
    /// Not sent: the request needs something no earlier answer gave.
    Skipped(String),
    /// Sent, and no complete answer came back.
    NoAnswer(String),
}

/// One exchange of the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replayed {
    pub name: String,
    pub method: String,
    /// The path as sent, or as recorded when the exchange was skipped.
    pub path: String,
    /// How often the request was sent (more than once only when the recording polls).
    pub attempts: u32,
    pub outcome: Outcome,
}

/// What a replay found, exchange by exchange, in the recording's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub exchanges: Vec<Replayed>,
}

impl Report {
    /// Every answer was the recorded one.
    pub fn is_clean(&self) -> bool {
        self.exchanges.iter().all(|e| e.outcome == Outcome::Same)
    }

    /// The exchanges that did not go as recorded.
    pub fn problems(&self) -> impl Iterator<Item = &Replayed> {
        self.exchanges.iter().filter(|e| e.outcome != Outcome::Same)
    }

    /// `Ok` when clean; otherwise the report itself, whose `Display` lists every problem, so a test
    /// can end with `report.into_result().map_err(|r| r.to_string())`.
    pub fn into_result(self) -> Result<(), Self> {
        if self.is_clean() { Ok(()) } else { Err(self) }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = |pick: fn(&Outcome) -> bool| self.exchanges.iter().filter(|e| pick(&e.outcome)).count();
        writeln!(
            f,
            "{} exchanges: {} as recorded, {} differ, {} without an answer, {} skipped",
            self.exchanges.len(),
            count(|o| *o == Outcome::Same),
            count(|o| matches!(o, Outcome::Differs(_))),
            count(|o| matches!(o, Outcome::NoAnswer(_))),
            count(|o| matches!(o, Outcome::Skipped(_))),
        )?;
        for exchange in self.problems() {
            writeln!(f, "- {} ({} {})", exchange.name, exchange.method, exchange.path)?;
            match &exchange.outcome {
                Outcome::Same => {}
                Outcome::Differs(differences) => {
                    for difference in differences {
                        writeln!(f, "    {difference}")?;
                    }
                }
                Outcome::Skipped(why) => writeln!(f, "    skipped: {why}")?,
                Outcome::NoAnswer(why) => writeln!(f, "    no answer: {why}")?,
            }
        }
        Ok(())
    }
}

/// The request as it goes on the wire.
struct Prepared {
    method: reqwest::Method,
    path: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    /// How long to wait before sending, for an authenticator code of a step that hasn't begun.
    wait: Duration,
}

impl Replay {
    /// `base_url` is where the API under test listens, e.g. `http://127.0.0.1:8080`.
    pub fn new(recording: Recording, base_url: &str) -> Result<Self, ReplayError> {
        let base = base_url.trim_end_matches('/');
        let host = base.strip_prefix("http://").or_else(|| base.strip_prefix("https://")).unwrap_or("");
        if host.is_empty() || host.contains(['/', '?', '#', ' ']) {
            return Err(ReplayError::BaseUrl(base_url.to_owned()));
        }
        Ok(Self {
            recording,
            base_url: base.to_owned(),
            totp: None,
            poll_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(100),
            request_timeout: Duration::from_secs(30),
        })
    }

    /// The TOTP secret of the operator on the server under test, as `create-operator` printed it.
    /// Without it the sign-in is skipped, and with it nearly everything after.
    pub fn totp_secret(mut self, secret: &str) -> Result<Self, ReplayError> {
        self.totp = Some(Totp::new(secret)?);
        Ok(self)
    }

    /// How long an exchange that waits for background work may keep asking (default 30 s).
    pub fn poll_timeout(mut self, timeout: Duration) -> Self {
        self.poll_timeout = timeout;
        self
    }

    /// The pause between two asks of such an exchange (default 100 ms).
    pub fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// How long one answer may take, event streams included (default 30 s).
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Replays every exchange in order. It does not stop at a difference: the report lists them all,
    /// and exchanges that depend on an answer that never came are skipped with the reason.
    pub async fn run(mut self) -> Result<Report, ReplayError> {
        // This client is the harness itself: it talks to the API under test at the base URL a test
        // gives, never to a source, so it is not adapter traffic and has no egress route (docs/02
        // §5.1 rule 2). No proxy from the environment, no redirects, no cookie jar: what is sent is
        // what the recording says.
        #[allow(clippy::disallowed_methods)]
        let builder = reqwest::Client::builder();
        let client = builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.request_timeout)
            .build()
            .map_err(|e| ReplayError::Client(e.to_string()))?;
        let mut vars = Vars::default();
        let mut report = Report { exchanges: Vec::new() };
        let exchanges = std::mem::take(&mut self.recording.exchanges);
        for exchange in &exchanges {
            let replayed = self.exchange(&client, exchange, &mut vars).await;
            report.exchanges.push(replayed);
        }
        Ok(report)
    }

    async fn exchange(&mut self, client: &reqwest::Client, exchange: &Exchange, vars: &mut Vars) -> Replayed {
        let recorded = &exchange.request;
        let done = |path: &str, attempts, outcome| Replayed {
            name: exchange.name.clone(),
            method: recorded.method.clone(),
            path: path.to_owned(),
            attempts,
            outcome,
        };
        let prepared = match self.prepare(exchange, vars) {
            Ok(prepared) => prepared,
            Err(why) => return done(&recorded.path, 0, Outcome::Skipped(why)),
        };
        if !prepared.wait.is_zero() {
            tokio::time::sleep(prepared.wait).await;
        }
        let started = Instant::now();
        let mut attempts = 0;
        loop {
            attempts += 1;
            let mut attempt_vars = vars.clone();
            let outcome = match send(client, &prepared).await {
                Ok(answer) => {
                    let differences = compare(&exchange.response, &answer, &mut attempt_vars);
                    if differences.is_empty() { Outcome::Same } else { Outcome::Differs(differences) }
                }
                Err(why) => Outcome::NoAnswer(why),
            };
            let again = exchange.poll && outcome != Outcome::Same && started.elapsed() < self.poll_timeout;
            if !again {
                // Also after differences: what the answer did show lets later exchanges go on.
                *vars = attempt_vars;
                return done(&prepared.path, attempts, outcome);
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }

    fn prepare(&mut self, exchange: &Exchange, vars: &Vars) -> Result<Prepared, String> {
        let recorded = &exchange.request;
        let needs = |missing: Vec<String>| format!("needs {} from an earlier answer", missing.join(", "));
        let method = reqwest::Method::from_bytes(recorded.method.as_bytes())
            .map_err(|_| format!("`{}` is not an HTTP method", recorded.method))?;
        let path = vars.fill(&recorded.path).map_err(needs)?;
        let mut query = Vec::new();
        for (key, value) in &recorded.query {
            query.push((key.clone(), vars.fill(value).map_err(needs)?));
        }
        let mut url = format!("{}{path}", self.base_url);
        if !query.is_empty() {
            url.push('?');
            url.push_str(&urlencode(&query));
        }
        let mut headers = Vec::new();
        for (name, value) in &recorded.headers {
            headers.push((name.clone(), vars.fill(value).map_err(needs)?));
        }
        let mut wait = Duration::ZERO;
        let body = match &recorded.body {
            RequestBody::None => None,
            RequestBody::Text(text) => Some(vars.fill(text).map_err(needs)?.into_bytes()),
            RequestBody::Bytes(bytes) => Some(bytes.clone()),
            RequestBody::Json(json) => {
                let mut code = None;
                if json.to_string().contains("{{totp}}") {
                    let totp =
                        self.totp.as_mut().ok_or("needs the operator's TOTP secret (Replay::totp_secret)")?;
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                    let next = totp.next(now);
                    wait = next.usable_in;
                    code = Some(next.digits);
                }
                Some(fill_json(json, vars, code.as_deref()).map_err(needs)?.to_string().into_bytes())
            }
        };
        Ok(Prepared { method, path, url, headers, body, wait })
    }
}

/// The JSON body to send: variables filled in, `"{{int:n}}"` as a number, `"{{totp}}"` as the code.
fn fill_json(json: &Json, vars: &Vars, totp: Option<&str>) -> Result<Json, Vec<String>> {
    Ok(match json {
        Json::String(template) => match tokens(template).as_slice() {
            [Token::Var { kind: Kind::Int, name: Some(name), raw }] => {
                Json::Number(vars.get(name).ok_or_else(|| vec![(*raw).to_owned()])?.to_owned())
            }
            [Token::Var { kind: Kind::Totp, raw, .. }] => {
                Json::String(totp.ok_or_else(|| vec![(*raw).to_owned()])?.to_owned())
            }
            _ => Json::String(vars.fill(template)?),
        },
        Json::Array(items) => {
            Json::Array(items.iter().map(|v| fill_json(v, vars, totp)).collect::<Result<_, _>>()?)
        }
        Json::Object(pairs) => Json::Object(
            pairs
                .iter()
                .map(|(k, v)| Ok((vars.fill(k)?, fill_json(v, vars, totp)?)))
                .collect::<Result<_, Vec<String>>>()?,
        ),
        other => other.clone(),
    })
}

async fn send(client: &reqwest::Client, prepared: &Prepared) -> Result<Answer, String> {
    let mut request = client.request(prepared.method.clone(), &prepared.url);
    for (name, value) in &prepared.headers {
        request = request.header(name, value);
    }
    if let Some(body) = &prepared.body {
        request = request.body(body.clone());
    }
    let response = request.send().await.map_err(|e| describe(&e.without_url()))?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (name.as_str().to_owned(), String::from_utf8_lossy(value.as_bytes()).into_owned())
        })
        .collect();
    let body = response.bytes().await.map_err(|e| describe(&e.without_url()))?.to_vec();
    Ok(Answer { status, headers, body })
}

/// A transport error with its causes, without the URL (the report names the exchange already).
fn describe(error: &reqwest::Error) -> String {
    let mut text = if error.is_timeout() { "timed out".to_owned() } else { error.to_string() };
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_url_is_a_scheme_and_a_host() {
        let recording = || {
            Recording::parse(
                r#"{"version":1,"operator":{"username":"o","password":"p"},"coverage":{},"exchanges":[]}"#,
            )
            .unwrap()
        };
        for good in ["http://127.0.0.1:8080", "http://127.0.0.1:8080/", "https://heimdall.test"] {
            assert!(Replay::new(recording(), good).is_ok(), "{good}");
        }
        for bad in ["", "127.0.0.1:8080", "http://", "http://host/api", "ftp://host", "http://host?x=1"] {
            assert!(matches!(Replay::new(recording(), bad), Err(ReplayError::BaseUrl(_))), "{bad}");
        }
    }

    #[test]
    fn a_json_body_gets_its_variables_numbers_and_code() {
        let mut vars = Vars::default();
        vars.set("id:1", "01MA50XHZ9YZJQMR1GW8ZRYAZQ");
        vars.set("int:2", "41");
        let body = Json::parse(
            r#"{"keep":"{{id:1}}","retract":["{{int:2}}"],"totp":"{{totp}}","n":0.5,"note":"id {{int:2}}"}"#,
        )
        .unwrap();
        assert_eq!(
            fill_json(&body, &vars, Some("123456")).unwrap().to_string(),
            r#"{"keep":"01MA50XHZ9YZJQMR1GW8ZRYAZQ","retract":[41],"totp":"123456","n":0.5,"note":"id 41"}"#
        );
        assert_eq!(fill_json(&body, &vars, None).unwrap_err(), ["{{totp}}"]);
        assert_eq!(fill_json(&body, &Vars::default(), Some("1")).unwrap_err(), ["{{id:1}}"]);
    }
}
