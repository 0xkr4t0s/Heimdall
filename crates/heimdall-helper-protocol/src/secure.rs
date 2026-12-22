//! How the two sides prove who they are, and the encrypted channel that follows.
//!
//! Both handshakes are of the [Noise protocol](https://noiseprotocol.org/noise.html), run by the
//! `snow` crate; this module only picks the patterns and cuts messages into Noise's 64 KiB pieces.
//!
//! - **Pairing** is `XXpsk0`: neither side knows the other's key yet, and the pairing code is the
//!   shared secret both must hold. Each ends up with the other's public key.
//! - **Every later connection** is `KK`: each side already holds the other's key, and only the holder
//!   of the matching private key can go on. Fresh one-time keys on both sides make every connection
//!   different, so a recorded one is worth nothing.
//!
//! What follows is encrypted and numbered with keys only the two ends of this handshake have. That is
//! what a signed challenge alone wouldn't give: a program that sits between the two and passes the
//! handshake on still can't read, change, repeat or add a message.
//!
//! The helper always speaks first. After its part of `KK` the API doesn't yet know that the
//! handshake is fresh; it does once the first sealed message opens.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use snow::{Builder, HandshakeState, StatelessTransportState};
use zeroize::Zeroizing;

use crate::code::PairingCode;
use crate::{MAX_MESSAGE, PROTOCOL};

const PAIRING: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";
const CONNECTING: &str = "Noise_KK_25519_ChaChaPoly_BLAKE2s";
const KEY: usize = 32;
/// Noise's largest message, and what its authentication tag takes of it.
const PIECE: usize = 65_535;
const TAG: usize = 16;
/// The message's length, before the message.
const HEADER: usize = 4;
/// No handshake message of the two patterns comes near it.
const MAX_HANDSHAKE: usize = 1024;

/// The peer isn't who it should be, or a message was changed, repeated, left out or too large. The
/// text never says which part of the cryptography failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecureError {
    #[error("the other side couldn't prove who it is")]
    Handshake,
    #[error("a message wasn't sealed by the other side")]
    Sealed,
    #[error("a message is too large")]
    TooLarge,
    #[error("a message can't be read")]
    Unreadable,
    #[error("not a key")]
    NotAKey,
}

/// The first message of a connection, sent as readable text. The handshake covers its exact bytes, so
/// it can't be changed on the way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    pub protocol: u32,
    #[serde(flatten)]
    pub purpose: Purpose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "purpose", rename_all = "snake_case")]
pub enum Purpose {
    Pair,
    Connect { helper_id: String },
}

impl Opening {
    pub fn new(purpose: Purpose) -> Self {
        Self { protocol: PROTOCOL, purpose }
    }

    pub fn to_text(&self) -> String {
        // Two numbers and strings: this can't fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The opening in `text`, with its protocol not yet compared.
    pub fn read(text: &str) -> Option<Self> {
        if text.len() > MAX_HANDSHAKE {
            return None;
        }
        serde_json::from_str(text).ok()
    }
}

/// The public half of a side's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey([u8; KEY]);

impl PublicKey {
    pub fn to_text(self) -> String {
        STANDARD.encode(self.0)
    }

    pub fn from_text(text: &str) -> Result<Self, SecureError> {
        decode_key(text).map(|bytes| Self(*bytes))
    }
}

/// One side's key pair, made for one pairing. The private half never prints.
#[derive(Clone)]
pub struct Keys {
    private: Zeroizing<[u8; KEY]>,
    public: PublicKey,
}

impl Keys {
    pub fn generate() -> Result<Self, SecureError> {
        let pair = builder(CONNECTING)?.generate_keypair().map_err(|_| SecureError::NotAKey)?;
        let private = Zeroizing::new(pair.private);
        Ok(Self {
            private: Zeroizing::new(private.as_slice().try_into().map_err(|_| SecureError::NotAKey)?),
            public: PublicKey(pair.public.try_into().map_err(|_| SecureError::NotAKey)?),
        })
    }

    pub fn public(&self) -> PublicKey {
        self.public
    }

    /// Both halves as text, to be stored where only their owner reads it.
    pub fn to_secret_text(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{}.{}", STANDARD.encode(self.private.as_slice()), self.public.to_text()))
    }

    pub fn from_secret_text(text: &str) -> Result<Self, SecureError> {
        let (private, public) = text.trim().split_once('.').ok_or(SecureError::NotAKey)?;
        Ok(Self { private: decode_key(private)?, public: PublicKey::from_text(public)? })
    }
}

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keys").field("public", &self.public.to_text()).finish_non_exhaustive()
    }
}

fn decode_key(text: &str) -> Result<Zeroizing<[u8; KEY]>, SecureError> {
    let bytes = Zeroizing::new(STANDARD.decode(text.trim()).map_err(|_| SecureError::NotAKey)?);
    bytes.as_slice().try_into().map(Zeroizing::new).map_err(|_| SecureError::NotAKey)
}

fn builder(pattern: &str) -> Result<Builder<'_>, SecureError> {
    Ok(Builder::new(pattern.parse().map_err(|_| SecureError::Handshake)?))
}

/// A handshake under way. The sides take turns with [`Handshake::write`] and [`Handshake::read`], the
/// helper first, until [`Handshake::is_finished`].
#[derive(Debug)]
pub struct Handshake(HandshakeState);

impl Handshake {
    /// The helper's side of a pairing. `opening` is the text it sent.
    pub fn pair_as_helper(opening: &str, keys: &Keys, code: &PairingCode) -> Result<Self, SecureError> {
        Self::start(PAIRING, opening, keys, None, Some(&code.secret()), true)
    }

    /// The API's side of a pairing. `opening` is the text it received.
    pub fn pair_as_api(opening: &str, keys: &Keys, code: &PairingCode) -> Result<Self, SecureError> {
        Self::start(PAIRING, opening, keys, None, Some(&code.secret()), false)
    }

    pub fn connect_as_helper(opening: &str, keys: &Keys, api: PublicKey) -> Result<Self, SecureError> {
        Self::start(CONNECTING, opening, keys, Some(&api), None, true)
    }

    pub fn connect_as_api(opening: &str, keys: &Keys, helper: PublicKey) -> Result<Self, SecureError> {
        Self::start(CONNECTING, opening, keys, Some(&helper), None, false)
    }

    fn start(
        pattern: &str,
        opening: &str,
        keys: &Keys,
        remote: Option<&PublicKey>,
        secret: Option<&[u8; 32]>,
        first: bool,
    ) -> Result<Self, SecureError> {
        let failed = |_| SecureError::Handshake;
        let mut b = builder(pattern)?
            .prologue(opening.as_bytes())
            .and_then(|b| b.local_private_key(keys.private.as_slice()))
            .map_err(failed)?;
        if let Some(remote) = remote {
            b = b.remote_public_key(&remote.0).map_err(failed)?;
        }
        if let Some(secret) = secret {
            b = b.psk(0, secret).map_err(failed)?;
        }
        let state = if first { b.build_initiator() } else { b.build_responder() };
        state.map(Self).map_err(failed)
    }

    pub fn is_finished(&self) -> bool {
        self.0.is_handshake_finished()
    }

    pub fn write(&mut self) -> Result<Vec<u8>, SecureError> {
        let mut out = vec![0; MAX_HANDSHAKE];
        let n = self.0.write_message(&[], &mut out).map_err(|_| SecureError::Handshake)?;
        out.truncate(n);
        Ok(out)
    }

    pub fn read(&mut self, message: &[u8]) -> Result<(), SecureError> {
        if message.len() > MAX_HANDSHAKE {
            return Err(SecureError::Handshake);
        }
        let mut payload = [0; MAX_HANDSHAKE];
        match self.0.read_message(message, &mut payload) {
            Ok(0) => Ok(()),
            _ => Err(SecureError::Handshake),
        }
    }

    /// The two halves of the channel, and the key the other side proved it holds.
    pub fn finish(self) -> Result<(Writer, Reader, PublicKey), SecureError> {
        let peer = self.0.get_remote_static().and_then(|k| k.try_into().ok()).map(PublicKey);
        let state = self.0.into_stateless_transport_mode().map_err(|_| SecureError::Handshake)?;
        let state = Arc::new(state);
        let peer = peer.ok_or(SecureError::Handshake)?;
        Ok((Writer { state: Arc::clone(&state), next: 0 }, Reader { state, next: 0 }, peer))
    }
}

/// Seals messages to the other side. Each must be sent, in order.
pub struct Writer {
    state: Arc<StatelessTransportState>,
    next: u64,
}

impl Writer {
    pub fn seal(&mut self, message: &impl Serialize) -> Result<Vec<u8>, SecureError> {
        let mut plain = vec![0; HEADER];
        serde_json::to_writer(&mut plain, message).map_err(|_| SecureError::Unreadable)?;
        let length = plain.len() - HEADER;
        if length > MAX_MESSAGE {
            return Err(SecureError::TooLarge);
        }
        let header = u32::try_from(length).map_err(|_| SecureError::TooLarge)?;
        plain[..HEADER].copy_from_slice(&header.to_be_bytes());
        let mut out = vec![0; plain.len() + plain.len().div_ceil(PIECE - TAG) * TAG];
        let mut written = 0;
        for piece in plain.chunks(PIECE - TAG) {
            written += self
                .state
                .write_message(self.next, piece, &mut out[written..])
                .map_err(|_| SecureError::Sealed)?;
            self.next += 1;
        }
        out.truncate(written);
        Ok(out)
    }
}

/// Opens the other side's messages. Each must be opened, in order: one that was left out or repeated
/// doesn't open, and neither does any after it.
pub struct Reader {
    state: Arc<StatelessTransportState>,
    next: u64,
}

impl Reader {
    pub fn open<M: DeserializeOwned>(&mut self, sealed: &[u8]) -> Result<M, SecureError> {
        if sealed.len() > max_sealed() {
            return Err(SecureError::TooLarge);
        }
        let mut plain = vec![0; sealed.len()];
        let mut read = 0;
        for piece in sealed.chunks(PIECE) {
            read += self
                .state
                .read_message(self.next, piece, &mut plain[read..])
                .map_err(|_| SecureError::Sealed)?;
            self.next += 1;
        }
        let (header, message) = plain[..read].split_first_chunk::<HEADER>().ok_or(SecureError::Sealed)?;
        // A message whose last pieces were cut off is a changed message.
        if u32::from_be_bytes(*header) as usize != message.len() {
            return Err(SecureError::Sealed);
        }
        serde_json::from_slice(message).map_err(|_| SecureError::Unreadable)
    }
}

/// The largest sealed message: what a WebSocket has to let through.
pub const fn max_sealed() -> usize {
    let plain = MAX_MESSAGE + HEADER;
    plain + plain.div_ceil(PIECE - TAG) * TAG
}
