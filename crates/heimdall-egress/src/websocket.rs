//! WebSocket connections to external sources. The opening request goes out through the same client as
//! every other one, so the route's proxy, its TLS and the closed failure are the same (06 §2).

use std::time::Duration;

use heimdall_core::AdapterError;
use reqwest::header::{
    CONNECTION, HeaderMap, HeaderValue, RETRY_AFTER, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::redirect::Policy;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::client::{builder_for, finish};
use crate::route::ResolvedRoute;

/// An open WebSocket: a stream and a sink of [`Message`](tokio_tungstenite::tungstenite::Message)s.
/// It answers pings while it is read.
pub type WebSocket = WebSocketStream<reqwest::Upgraded>;

/// Opens the WebSocket at `url` (`ws://` or `wss://`) over the route, with `headers` on the opening
/// request. `timeout` covers all of it, and a message bigger than `max_message` bytes ends the
/// connection. The caller has checked that the route is up.
///
/// Redirects aren't followed: one would take the headers, and a key among them, along. Errors never
/// hold the URL.
pub async fn connect_websocket(
    route: &ResolvedRoute,
    url: &str,
    headers: HeaderMap,
    timeout: Duration,
    max_message: usize,
) -> Result<WebSocket, AdapterError> {
    let url = match url.split_once("://") {
        Some(("wss", rest)) => format!("https://{rest}"),
        Some(("ws", rest)) => format!("http://{rest}"),
        _ => return Err(AdapterError::not_configured("a WebSocket address starts with wss:// or ws://")),
    };
    let client = finish(route, builder_for(route)?.connect_timeout(timeout).redirect(Policy::none()))?;
    let key = generate_key();
    let request = client
        .get(url)
        .headers(headers)
        .header(CONNECTION, HeaderValue::from_static("Upgrade"))
        .header(UPGRADE, HeaderValue::from_static("websocket"))
        .header(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"))
        .header(SEC_WEBSOCKET_KEY, key.as_str());
    let failed = |_| AdapterError::source_unavailable("the connection failed");
    let opening = async {
        let response = request.send().await.map_err(failed)?;
        let status = response.status().as_u16();
        let message = format!("HTTP {status}");
        let seconds = response.headers().get(RETRY_AFTER).and_then(|v| v.to_str().ok()?.trim().parse().ok());
        match status {
            101 => {}
            429 => return Err(AdapterError::rate_limited(message, seconds.map(Duration::from_secs))),
            401 | 403 => return Err(AdapterError::blocked(message)),
            _ => return Err(AdapterError::source_unavailable(message)),
        }
        let accept = response.headers().get(SEC_WEBSOCKET_ACCEPT).map(HeaderValue::as_bytes);
        if accept != Some(derive_accept_key(key.as_bytes()).as_bytes()) {
            return Err(AdapterError::source_unavailable("the answer is not a WebSocket's"));
        }
        response.upgrade().await.map_err(failed)
    };
    let upgraded = tokio::time::timeout(timeout, opening)
        .await
        .map_err(|_| AdapterError::timeout(format!("no connection in {} s", timeout.as_secs())))??;
    let config =
        WebSocketConfig::default().max_message_size(Some(max_message)).max_frame_size(Some(max_message));
    Ok(WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(config)).await)
}
