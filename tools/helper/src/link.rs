//! The connection to Heimdall: pairing, the long-lived connection on which requests arrive, and
//! disconnecting. The helper always dials out; nothing here listens.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures::stream::{SplitSink, SplitStream};
use futures::{FutureExt, SinkExt, StreamExt};
use heimdall_helper_protocol::secure::max_sealed;
use heimdall_helper_protocol::{
    Failure, FailureCode, FromHelper, Handshake, HelperInfo, Keys, Opening, PairingCode, PublicKey, Purpose,
    Reader, SecureError, ToHelper, Writer, refusal,
};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};
use tokio_util::sync::CancellationToken;

use crate::actions::Actions;
use crate::state::Pairing;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const OPENING_TIME: Duration = Duration::from_secs(10);
/// Heimdall asks for a sign of life every 20 seconds; without one for this long it is gone.
const SILENCE: Duration = Duration::from_secs(60);
/// For the containers of cancelled requests to be removed.
const CLEAN_UP: Duration = Duration::from_secs(90);
const LAST_MESSAGES: Duration = Duration::from_secs(5);
/// Requests at a time, whatever they are.
const REQUESTS: usize = 32;
/// Messages waiting for one request. One that falls further behind is cancelled: waiting for it here
/// would keep everything else from coming in.
const MESSAGES: usize = 1024;
/// Answers waiting to be sent. An action that is faster than the connection waits for it.
const WAITING: usize = 64;

/// Why there is no connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("Heimdall isn't running at {0}")]
    Unreachable(String),
    /// The text is for the operator. Anyone can send it, so nothing is forgotten over it.
    #[error("{0}")]
    Refused(String),
    #[error(
        "what answers at Heimdall's address couldn't prove that it is the Heimdall this helper is paired with"
    )]
    Impostor,
    #[error("the connection ended before it was ready")]
    Ended,
}

/// How a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Lost,
    /// The operator disconnected this helper in Settings.
    Forgotten,
    Stopped,
}

/// A connection on which both sides have proven who they are.
pub struct Link {
    socket: Socket,
    writer: Writer,
    reader: Reader,
    peer: PublicKey,
}

fn refused(reason: &str) -> LinkError {
    LinkError::Refused(match reason {
        refusal::PROTOCOL => {
            "Heimdall and this helper are of different versions; update the older one".into()
        }
        refusal::CODE => {
            "that code isn't right, or it has expired or been used; get a new one in Settings".into()
        }
        refusal::UNKNOWN => {
            "Heimdall isn't paired with this helper any more; run `heimdall-helper disconnect` and pair again"
                .into()
        }
        refusal::KEY => {
            "Heimdall didn't accept this helper's key; disconnect on both sides and pair again".into()
        }
        refusal::FAILED => "something went wrong in Heimdall; its log says what".into(),
        _ => "Heimdall closed the connection".into(),
    })
}

impl Link {
    async fn open(
        url: &str,
        purpose: Purpose,
        handshake: impl FnOnce(&str) -> Result<Handshake, SecureError>,
    ) -> Result<Self, LinkError> {
        let opened = timeout(OPENING_TIME, async {
            let config = WebSocketConfig::default()
                .max_message_size(Some(max_sealed()))
                .max_frame_size(Some(max_sealed()));
            let (mut socket, _) = connect_async_with_config(url, Some(config), false)
                .await
                .map_err(|_| LinkError::Unreachable(url.to_owned()))?;
            let opening = Opening::new(purpose).to_text();
            let mut handshake = handshake(&opening).map_err(|_| LinkError::Impostor)?;
            send(&mut socket, Message::Text(opening.into())).await?;
            loop {
                let ours = handshake.write().map_err(|_| LinkError::Impostor)?;
                send(&mut socket, Message::Binary(ours.into())).await?;
                if handshake.is_finished() {
                    break;
                }
                let theirs = binary(&mut socket).await?;
                handshake.read(&theirs).map_err(|_| LinkError::Impostor)?;
                if handshake.is_finished() {
                    break;
                }
            }
            let (writer, reader, peer) = handshake.finish().map_err(|_| LinkError::Impostor)?;
            Ok(Self { socket, writer, reader, peer })
        });
        opened.await.unwrap_or(Err(LinkError::Ended))
    }

    /// Connects to the Heimdall of `pairing`.
    pub async fn connect(url: &str, pairing: &Pairing, info: HelperInfo) -> Result<Self, LinkError> {
        let purpose = Purpose::Connect { helper_id: pairing.helper_id.clone() };
        let shake = |opening: &str| Handshake::connect_as_helper(opening, &pairing.keys, pairing.api_key);
        let mut link = Self::open(url, purpose, shake).await?;
        link.say(&FromHelper::Hello(info)).await?;
        Ok(link)
    }

    async fn say(&mut self, message: &FromHelper) -> Result<(), LinkError> {
        let sealed = self.writer.seal(message).map_err(|_| LinkError::Ended)?;
        send(&mut self.socket, Message::Binary(sealed.into())).await
    }

    /// Tells Heimdall that the operator disconnected here, and waits until it has forgotten this
    /// helper.
    pub async fn leave(mut self) -> Result<(), LinkError> {
        self.say(&FromHelper::Leave).await?;
        let closed = async { while let Some(Ok(_)) = self.socket.next().await {} };
        timeout(OPENING_TIME, closed).await.map_err(|_| LinkError::Ended)
    }

    /// Answers requests until the connection ends or `stop` says so. When this returns, everything the
    /// requests started has ended too.
    pub async fn serve(self, actions: &Arc<Actions>, stop: &CancellationToken) -> Ended {
        let (sink, mut stream) = self.socket.split();
        let (say, answers) = mpsc::channel(WAITING);
        // Apart from the reading, so that a large answer on its way out never keeps a cancel from
        // coming in.
        let mut sender = tokio::spawn(answer(sink, self.writer, answers));
        let mut requests = Requests { actions, say, running: JoinSet::new(), under_way: HashMap::new() };
        let ended = tokio::select! {
            ended = requests.receive(&mut stream, self.reader) => ended,
            _ = &mut sender => Ended::Lost,
            () = stop.cancelled() => Ended::Stopped,
        };
        if ended != Ended::Stopped {
            sender.abort();
        }
        requests.end().await;
        // One that ended by itself was already waited for above, and can't be a second time.
        if !sender.is_finished() && timeout(LAST_MESSAGES, &mut sender).await.is_err() {
            sender.abort();
        }
        ended
    }
}

/// Pairs with the Heimdall at `url`. The code never travels: both sides show that they know it.
pub async fn pair(url: &str, code: &PairingCode, info: HelperInfo) -> Result<Pairing, LinkError> {
    let keys = Keys::generate().map_err(|_| LinkError::Ended)?;
    let shake = |opening: &str| Handshake::pair_as_helper(opening, &keys, code);
    let mut link = Link::open(url, Purpose::Pair, shake).await.map_err(|e| match e {
        // What answered doesn't know the code.
        LinkError::Impostor => LinkError::Refused("what answers at Heimdall's address isn't Heimdall".into()),
        other => other,
    })?;
    link.say(&FromHelper::Pair(info)).await?;
    let answer = timeout(OPENING_TIME, binary(&mut link.socket)).await.unwrap_or(Err(LinkError::Ended))?;
    match link.reader.open(&answer) {
        Ok(ToHelper::Paired { helper_id }) => Ok(Pairing { helper_id, api_key: link.peer, keys }),
        _ => Err(LinkError::Ended),
    }
}

async fn send(socket: &mut Socket, message: Message) -> Result<(), LinkError> {
    match socket.send(message).await {
        Ok(()) => Ok(()),
        // Heimdall may have said why before it closed.
        Err(_) => Err(binary(socket).await.err().unwrap_or(LinkError::Ended)),
    }
}

/// The next binary message, or why there is none.
async fn binary(socket: &mut Socket) -> Result<Vec<u8>, LinkError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(bytes.into()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(Message::Close(Some(frame)))) => return Err(refused(&frame.reason)),
            _ => return Err(LinkError::Ended),
        }
    }
}

/// Seals and sends answers until nobody can give any more, then closes the connection.
async fn answer(
    mut sink: SplitSink<Socket, Message>,
    mut writer: Writer,
    mut answers: mpsc::Receiver<FromHelper>,
) {
    while let Some(message) = answers.recv().await {
        let sealed = match (writer.seal(&message), message) {
            (Ok(sealed), _) => sealed,
            (Err(SecureError::TooLarge), FromHelper::Event { id, .. } | FromHelper::Done { id, .. }) => {
                let failure = Failure::new(FailureCode::Internal, "the answer is too large to send");
                let Ok(sealed) = writer.seal(&FromHelper::Failed { id, failure }) else { return };
                sealed
            }
            _ => return,
        };
        if sink.send(Message::Binary(sealed.into())).await.is_err() {
            return;
        }
    }
    let _ = sink.close().await;
}

/// The requests under way on one connection.
struct Requests<'a> {
    actions: &'a Arc<Actions>,
    say: mpsc::Sender<FromHelper>,
    running: JoinSet<u64>,
    under_way: HashMap<u64, UnderWay>,
}

struct UnderWay {
    cancel: CancellationToken,
    messages: mpsc::Sender<Value>,
}

impl Requests<'_> {
    async fn receive(&mut self, stream: &mut SplitStream<Socket>, mut reader: Reader) -> Ended {
        loop {
            let message = tokio::select! {
                Some(done) = self.running.join_next() => {
                    if let Ok(id) = done {
                        self.under_way.remove(&id);
                    }
                    continue;
                }
                message = timeout(SILENCE, stream.next()) => message,
            };
            let sealed = match message {
                Ok(Some(Ok(Message::Binary(sealed)))) => sealed,
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
                _ => return Ended::Lost,
            };
            match reader.open::<ToHelper>(&sealed) {
                Ok(ToHelper::Request { id, action, input }) => self.start(id, action, input).await,
                Ok(ToHelper::Message { id, message }) => {
                    if let Some(request) = self.under_way.get(&id)
                        && let Err(mpsc::error::TrySendError::Full(_)) = request.messages.try_send(message)
                    {
                        request.cancel.cancel();
                    }
                }
                Ok(ToHelper::Cancel { id }) => {
                    if let Some(request) = self.under_way.get(&id) {
                        request.cancel.cancel();
                    }
                }
                Ok(ToHelper::Forget) => return Ended::Forgotten,
                Ok(ToHelper::Paired { .. }) | Err(_) => return Ended::Lost,
            }
        }
    }

    async fn start(&mut self, id: u64, action: String, input: Value) {
        if self.under_way.contains_key(&id) {
            return;
        }
        if self.under_way.len() >= REQUESTS {
            let failure = Failure::new(FailureCode::Busy, "the helper has too many requests at once");
            let _ = self.say.send(FromHelper::Failed { id, failure }).await;
            return;
        }
        let cancel = CancellationToken::new();
        let (messages, given) = mpsc::channel(MESSAGES);
        self.under_way.insert(id, UnderWay { cancel: cancel.clone(), messages });
        let (actions, say) = (Arc::clone(self.actions), self.say.clone());
        self.running.spawn(async move {
            let (events, mut parts) = mpsc::channel(1);
            let run = async {
                let ended = AssertUnwindSafe(actions.run(&action, input, given, &cancel, &events))
                    .catch_unwind()
                    .await;
                drop(events);
                ended
                    .unwrap_or_else(|_| Err(Failure::new(FailureCode::Internal, "the helper made a mistake")))
            };
            let pass = async {
                while let Some(event) = parts.recv().await {
                    let _ = say.send(FromHelper::Event { id, event }).await;
                }
            };
            let (ended, ()) = tokio::join!(run, pass);
            let _ = say
                .send(match ended {
                    Ok(output) => FromHelper::Done { id, output },
                    Err(failure) => FromHelper::Failed { id, failure },
                })
                .await;
            id
        });
    }

    /// Cancels everything and waits until it has cleaned up after itself.
    async fn end(mut self) {
        for request in self.under_way.values() {
            request.cancel.cancel();
        }
        let _ = timeout(CLEAN_UP, async { while self.running.join_next().await.is_some() {} }).await;
    }
}
