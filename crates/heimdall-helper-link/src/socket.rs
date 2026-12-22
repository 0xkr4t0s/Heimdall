//! `WS /api/helper/link`: the connection the helper opens. It isn't behind the operator's sign-in;
//! the helper proves who it is with its key, or with the pairing code the first time.

use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use heimdall_core::new_id;
pub use heimdall_helper_protocol::PATH;
use heimdall_helper_protocol::secure::max_sealed;
use heimdall_helper_protocol::{
    Failure, FailureCode, FromHelper, Handshake, HelperInfo, Keys, Opening, PROTOCOL, PublicKey, Purpose,
    Reader, SecureError, ToHelper, Writer, refusal,
};
use heimdall_store::audit::AuditError;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::hub::Hub;
use crate::store;

/// For everything before the helper is trusted.
const OPENING_TIME: Duration = Duration::from_secs(10);
/// The API asks for a sign of life this often, and gives up after three times that without any.
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(60);
/// The close code of a refusal; the reason says which (`heimdall_helper_protocol::refusal`).
const REFUSED: u16 = 4403;

/// The WebSocket at its full path, outside the sign-in layer.
pub fn link_router<S>(hub: Hub) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().route(PATH, get(link)).with_state(hub)
}

async fn link(State(hub): State<Hub>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    // Browsers always name the page a WebSocket comes from. The helper isn't a page.
    if headers.contains_key(header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = hub.openings().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade.max_message_size(max_sealed()).max_frame_size(max_sealed()).on_upgrade(move |mut ws| async move {
        let opened = timeout(OPENING_TIME, open(&hub, &mut ws)).await;
        drop(permit);
        match opened {
            Ok(Ok(Some(open))) => serve(&hub, ws, open).await,
            Ok(Ok(None)) => {
                let _ = ws.send(Message::Close(None)).await;
            }
            Ok(Err(refused)) => {
                tracing::warn!(module = "helper", reason = refused.0, "helper.refused");
                let frame = CloseFrame { code: REFUSED, reason: refused.0.into() };
                let _ = ws.send(Message::Close(Some(frame))).await;
            }
            Err(_) => tracing::warn!(module = "helper", "helper.opening_timed_out"),
        }
    })
}

/// Why a connection was refused: one of `heimdall_helper_protocol::refusal`.
struct Refused(&'static str);

/// A helper that has proven who it is.
struct Open {
    helper_id: String,
    info: HelperInfo,
    writer: Writer,
    reader: Reader,
}

/// From the opening to a trusted helper, or `None` after a pairing, whose connection ends there.
async fn open(hub: &Hub, ws: &mut WebSocket) -> Result<Option<Open>, Refused> {
    let Some(Ok(Message::Text(text))) = ws.recv().await else { return Err(Refused(refusal::PROTOCOL)) };
    let opening = Opening::read(&text).ok_or(Refused(refusal::PROTOCOL))?;
    if opening.protocol != PROTOCOL {
        return Err(Refused(refusal::PROTOCOL));
    }
    match opening.purpose {
        Purpose::Pair => pair(hub, ws, &text).await.map(|()| None),
        Purpose::Connect { helper_id } => connect(hub, ws, &text, helper_id).await.map(Some),
    }
}

async fn binary(ws: &mut WebSocket) -> Option<axum::body::Bytes> {
    loop {
        match ws.recv().await? {
            Ok(Message::Binary(bytes)) => return Some(bytes),
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            _ => return None,
        }
    }
}

/// The handshake, the helper first; `None` when the other side isn't who it should be.
async fn shake(ws: &mut WebSocket, mut handshake: Handshake) -> Option<(Writer, Reader, PublicKey)> {
    while !handshake.is_finished() {
        handshake.read(&binary(ws).await?).ok()?;
        if !handshake.is_finished() {
            let answer = handshake.write().ok()?;
            ws.send(Message::Binary(answer.into())).await.ok()?;
        }
    }
    handshake.finish().ok()
}

fn failed(error: &dyn std::fmt::Display) -> Refused {
    tracing::error!(module = "helper", %error, "helper.link_failed");
    Refused(refusal::FAILED)
}

async fn pair(hub: &Hub, ws: &mut WebSocket, opening: &str) -> Result<(), Refused> {
    let wrong = || Refused(refusal::CODE);
    let code = hub.waiting_code().ok_or_else(wrong)?;
    let own = Keys::generate().map_err(|e| failed(&e))?;
    let handshake = Handshake::pair_as_api(opening, &own, &code).map_err(|e| failed(&e))?;
    let (mut writer, mut reader, helper_key) = shake(ws, handshake).await.ok_or_else(wrong)?;
    let first = binary(ws).await.ok_or_else(wrong)?;
    let Ok(FromHelper::Pair(info)) = reader.open(&first) else { return Err(wrong()) };
    if !hub.use_code(&code) {
        return Err(wrong());
    }
    let id = new_id();
    let sealed = hub.seal_keys(&id, &own).map_err(|e| failed(&e))?;
    let kept = async {
        let mut tx = hub.db().begin().await?;
        store::insert(&mut tx, &id, &info, &helper_key.to_text(), &sealed).await?;
        Ok::<_, AuditError>(tx.commit().await?)
    };
    kept.await.map_err(|e| failed(&e))?;
    tracing::info!(module = "helper", helper = %id, "helper.paired");
    // If this doesn't arrive, Settings shows a helper that never connects and offers to disconnect it.
    let answer = writer.seal(&ToHelper::Paired { helper_id: id }).map_err(|e| failed(&e))?;
    let _ = ws.send(Message::Binary(answer.into())).await;
    Ok(())
}

async fn connect(hub: &Hub, ws: &mut WebSocket, opening: &str, helper_id: String) -> Result<Open, Refused> {
    let paired = async { store::current(&mut *hub.db().acquire().await?).await };
    let paired = paired.await.map_err(|e| failed(&e))?;
    let paired = paired.filter(|p| p.id == helper_id).ok_or(Refused(refusal::UNKNOWN))?;
    let own = hub.own_keys(Some(&paired)).map_err(|e| failed(&e))?.ok_or(Refused(refusal::FAILED))?;
    let helper_key = PublicKey::from_text(&paired.helper_key).map_err(|e| failed(&e))?;
    let handshake = Handshake::connect_as_api(opening, &own, helper_key).map_err(|e| failed(&e))?;
    let wrong = || Refused(refusal::KEY);
    let (writer, mut reader, _) = shake(ws, handshake).await.ok_or_else(wrong)?;
    // Only now is it sure that the handshake wasn't a recording.
    let first = binary(ws).await.ok_or_else(wrong)?;
    let Ok(FromHelper::Hello(info)) = reader.open(&first) else { return Err(wrong()) };
    Ok(Open { helper_id, info, writer, reader })
}

async fn serve(hub: &Hub, ws: WebSocket, open: Open) {
    let Open { helper_id, info, writer, reader } = open;
    let (number, outgoing) = hub.attach(&helper_id, info.clone());
    let still_paired = async { store::connected(&mut *hub.db().acquire().await?, &helper_id, &info).await };
    match still_paired.await {
        Ok(true) => {
            tracing::info!(module = "helper", helper = %helper_id, version = %info.version, "helper.connected");
            // Apart, so that a large message on its way out never keeps one from coming in.
            let (sink, stream) = ws.split();
            tokio::select! {
                () = send(hub, &number, sink, writer, outgoing) => {}
                () = receive(hub, &number, &helper_id, stream, reader) => {}
            }
            tracing::info!(module = "helper", helper = %helper_id, "helper.connection_ended");
        }
        // Disconnected while it was connecting.
        Ok(false) => {}
        Err(e) => {
            failed(&e);
        }
    }
    hub.detach(&number);
}

/// Sends what is queued until the hub lets go of this connection, and asks for signs of life.
async fn send(
    hub: &Hub,
    number: &str,
    mut sink: SplitSink<WebSocket, Message>,
    mut writer: Writer,
    mut outgoing: mpsc::UnboundedReceiver<ToHelper>,
) {
    let mut ping = tokio::time::interval(PING_EVERY);
    loop {
        let message = tokio::select! {
            message = outgoing.recv() => match message {
                Some(message) => match writer.seal(&message) {
                    Ok(sealed) => Message::Binary(sealed.into()),
                    Err(SecureError::TooLarge) => {
                        if let ToHelper::Request { id, .. } = message {
                            let failure =
                                Failure::new(FailureCode::BadInput, "that is too much for one request");
                            hub.end(number, id, Err(failure));
                        }
                        continue;
                    }
                    Err(e) => {
                        tracing::error!(module = "helper", error = %e, "helper.seal_failed");
                        break;
                    }
                },
                None => break,
            },
            _ = ping.tick() => Message::Ping(axum::body::Bytes::new()),
        };
        if sink.send(message).await.is_err() {
            return;
        }
    }
    let _ = sink.close().await;
}

async fn receive(
    hub: &Hub,
    number: &str,
    helper_id: &str,
    mut stream: SplitStream<WebSocket>,
    mut reader: Reader,
) {
    while let Ok(Some(Ok(message))) = timeout(SILENCE, stream.next()).await {
        let sealed = match message {
            Message::Binary(sealed) => sealed,
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Text(_) | Message::Close(_) => return,
        };
        match reader.open::<FromHelper>(&sealed) {
            Ok(FromHelper::Event { id, event }) => hub.event(number, id, event),
            Ok(FromHelper::Done { id, output }) => hub.end(number, id, Ok(output)),
            Ok(FromHelper::Failed { id, failure }) => hub.end(number, id, Err(failure)),
            Ok(FromHelper::Leave) => {
                let forget = async {
                    let mut tx = hub.db().begin().await?;
                    store::delete(&mut tx, Some(helper_id), "helper").await?;
                    Ok::<_, AuditError>(tx.commit().await?)
                };
                if let Err(e) = forget.await {
                    failed(&e);
                }
                return;
            }
            Ok(FromHelper::Pair(_) | FromHelper::Hello(_)) => return,
            Err(e) => {
                tracing::warn!(module = "helper", error = %e, "helper.bad_message");
                return;
            }
        }
    }
}
