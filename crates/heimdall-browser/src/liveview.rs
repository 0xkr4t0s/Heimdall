//! Live view of a browser run for challenge hand-off (UI-003, ADR-0013). Port of
//! `browser/liveview.py`.
//!
//! The browser worker shows its Chromium on an Xvfb display that x11vnc serves on the internal
//! Docker network. While a run has a browser, the worker records where that VNC server is
//! (`liveview:run:<run_id>`). The API issues one-time tokens (60 s, single use) and relays an
//! authenticated WebSocket from the operator's browser to that address. Nothing is published on
//! the host.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};

use crate::profiles::ttl_secs;

pub const TOKEN_TTL_S: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveViewAddress {
    pub host: String,
    pub port: u16,
    pub profile: String,
}

fn run_key(run_id: &str) -> String {
    format!("liveview:run:{run_id}")
}

fn token_key(token: &str) -> String {
    format!("liveview:token:{token}")
}

/// This container's address on the Docker network, which the API can connect to
/// (`socket.gethostbyname(socket.gethostname())`). Outside a container (development, tests) the
/// hostname may not resolve; loopback is right there.
pub async fn own_host() -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if name.is_empty() {
        return "127.0.0.1".to_owned();
    }
    // gethostbyname answers with an IPv4 address only.
    match tokio::net::lookup_host((name.as_str(), 0)).await {
        Ok(addrs) => addrs
            .map(|a| a.ip())
            .find(std::net::IpAddr::is_ipv4)
            .map_or_else(|| "127.0.0.1".to_owned(), |ip| ip.to_string()),
        Err(_) => "127.0.0.1".to_owned(),
    }
}

/// The JSON the reference stores: `json.dumps({"host": ..., "port": ..., "profile": ...})`.
fn encode(address: &LiveViewAddress) -> String {
    format!(
        "{{\"host\": {}, \"port\": {}, \"profile\": {}}}",
        py_json_str(&address.host),
        address.port,
        py_json_str(&address.profile)
    )
}

/// A JSON string as `json.dumps` writes it (ASCII only, `\uXXXX` escapes).
fn py_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

pub async fn register(
    redis: &ConnectionManager,
    run_id: &str,
    address: &LiveViewAddress,
    ttl_s: f64,
) -> redis::RedisResult<()> {
    redis.clone().set_ex(run_key(run_id), encode(address), ttl_secs(ttl_s)).await
}

pub async fn forget(redis: &ConnectionManager, run_id: &str) -> redis::RedisResult<()> {
    let _: i64 = redis.clone().del(run_key(run_id)).await?;
    Ok(())
}

/// Where the run's VNC server is, while the run has a browser. A value that can't be read is an
/// error, as in the reference.
pub async fn lookup(redis: &ConnectionManager, run_id: &str) -> redis::RedisResult<Option<LiveViewAddress>> {
    let raw: Option<String> = redis.clone().get(run_key(run_id)).await?;
    raw.map(|raw| {
        serde_json::from_str::<LiveViewAddress>(&raw).map_err(|e| {
            redis::RedisError::from((redis::ErrorKind::Parse, "live-view address", e.to_string()))
        })
    })
    .transpose()
}

/// `secrets.token_urlsafe(32)` stored for [`TOKEN_TTL_S`] seconds, naming the run.
pub async fn issue_token(redis: &ConnectionManager, run_id: &str) -> redis::RedisResult<String> {
    let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    redis.clone().set_ex::<_, _, ()>(token_key(&token), run_id, TOKEN_TTL_S).await?;
    Ok(token)
}

/// The run the token was issued for, once; the token is gone afterwards.
pub async fn redeem_token(redis: &ConnectionManager, token: &str) -> redis::RedisResult<Option<String>> {
    // len() counts characters in Python.
    if token.is_empty() || token.chars().count() > 128 {
        return Ok(None);
    }
    redis.clone().get_del(token_key(token)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_address_is_the_json_python_writes() {
        let a = LiveViewAddress { host: "172.18.0.5".into(), port: 5900, profile: "yandex/0".into() };
        assert_eq!(encode(&a), r#"{"host": "172.18.0.5", "port": 5900, "profile": "yandex/0"}"#);
        let odd = LiveViewAddress { host: "h\"é".into(), port: 1, profile: "x\n😀".into() };
        assert_eq!(encode(&odd), r#"{"host": "h\"\u00e9", "port": 1, "profile": "x\n\ud83d\ude00"}"#);
        assert_eq!(serde_json::from_str::<LiveViewAddress>(&encode(&odd)).unwrap(), odd);
    }
}
