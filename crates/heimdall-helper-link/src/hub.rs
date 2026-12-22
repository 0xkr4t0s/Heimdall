//! What the API process holds about the helper: a pairing code that waits, the connection, and the
//! calls under way on it.
//!
//! The process has one [`Hub`]. A call is written to the audit log before it is sent, and again when it
//! ended, however that came about. The input isn't: it may hold case text.

use std::collections::HashMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use async_trait::async_trait;
use heimdall_ai::plans::{HelperCaller, HelperDesk};
use heimdall_core::new_id;
use heimdall_core::secret::Secret;
use heimdall_core::vault::{Vault, VaultError};
use heimdall_helper_protocol::{
    Action, Failure, FailureCode, HelperInfo, Interactive, Keys, PairingCode, ToHelper,
};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde_json::Value;
use time::OffsetDateTime;
use tokio::sync::{Semaphore, mpsc};

use crate::store::{self, Paired};

/// How long a pairing code can be used.
pub const CODE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Parts of one answer that may wait for the caller. A caller that falls further behind loses the call
/// rather than holding up every other one.
const WAITING_PARTS: usize = 1024;

/// Connections that haven't proven anything yet, at once.
const OPENINGS: usize = 8;

/// Who asks, for the audit log.
#[derive(Debug, Clone)]
pub struct Caller {
    /// `operator`, `system` or `adapter:<name>`.
    pub actor: String,
    pub case_id: Option<String>,
}

impl Caller {
    pub fn operator() -> Self {
        Self { actor: "operator".to_owned(), case_id: None }
    }
}

/// Why Heimdall's own keys can't be used, for the operator.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeysError {
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(
        "the pairing can't be read with this HEIMDALL_SECRETS_KEY; disconnect the helper and pair it again"
    )]
    Unreadable,
}

/// The name Heimdall's keys for a helper are sealed under.
fn sealed_name(helper_id: &str) -> String {
    format!("helper_key:{helper_id}")
}

/// See the module's documentation. Cloning is cheap: every clone is the same hub.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

struct Inner {
    db: Database,
    secrets_key: Option<Secret>,
    waiting: Mutex<Option<Waiting>>,
    link: Mutex<Option<Link>>,
    openings: Arc<Semaphore>,
}

struct Waiting {
    code: PairingCode,
    until: Instant,
    expires_at: OffsetDateTime,
}

struct Link {
    /// Tells this connection from one that replaced it.
    number: String,
    helper_id: String,
    info: HelperInfo,
    out: mpsc::UnboundedSender<ToHelper>,
    calls: HashMap<u64, Running>,
    next_id: u64,
}

struct Running {
    parts: mpsc::Sender<Part>,
    overrun: Arc<AtomicBool>,
    record: Record,
}

/// What the audit entry about the end of a call says.
struct Record {
    caller: Caller,
    helper_id: String,
    action: String,
    request: String,
    started: Instant,
}

enum Part {
    Event(Value),
    Done(Value),
    Failed(Failure),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while it holds one of these, and the values stay whole if it did.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Hub {
    pub fn new(db: Database, secrets_key: Option<Secret>) -> Self {
        Self(Arc::new(Inner {
            db,
            secrets_key,
            waiting: Mutex::new(None),
            link: Mutex::new(None),
            openings: Arc::new(Semaphore::new(OPENINGS)),
        }))
    }

    pub(crate) fn db(&self) -> &Database {
        &self.0.db
    }

    /// Seals `keys`, Heimdall's own for the helper `id`, with `HEIMDALL_SECRETS_KEY`.
    pub(crate) fn seal_keys(&self, id: &str, keys: &Keys) -> Result<String, KeysError> {
        Ok(Vault::new(self.0.secrets_key.as_ref())?.seal(&sealed_name(id), &keys.to_secret_text())?)
    }

    /// Heimdall's own keys for the paired helper. Without a pairing it only says whether keys can be
    /// sealed at all (`None`).
    pub(crate) fn own_keys(&self, paired: Option<&Paired>) -> Result<Option<Keys>, KeysError> {
        let vault = Vault::new(self.0.secrets_key.as_ref())?;
        let Some(paired) = paired else { return Ok(None) };
        let text = vault
            .open(&sealed_name(&paired.id), &paired.own_keys_sealed)
            .map_err(|_| KeysError::Unreadable)?;
        Keys::from_secret_text(text.expose()).map(Some).map_err(|_| KeysError::Unreadable)
    }

    pub(crate) fn openings(&self) -> Arc<Semaphore> {
        Arc::clone(&self.0.openings)
    }

    // --- pairing ----------------------------------------------------------------------------------

    /// A new pairing code, in place of one that was still waiting.
    pub fn start_pairing(&self) -> (PairingCode, OffsetDateTime) {
        self.start_pairing_for(CODE_LIFETIME)
    }

    /// [`Hub::start_pairing`] with another lifetime, for tests.
    pub fn start_pairing_for(&self, lifetime: std::time::Duration) -> (PairingCode, OffsetDateTime) {
        let code = PairingCode::random();
        let expires_at = heimdall_core::timeutil::utcnow() + lifetime;
        *lock(&self.0.waiting) =
            Some(Waiting { code: code.clone(), until: Instant::now() + lifetime, expires_at });
        (code, expires_at)
    }

    pub fn stop_pairing(&self) {
        *lock(&self.0.waiting) = None;
    }

    /// When the code that waits stops working, if there is one.
    pub fn pairing_until(&self) -> Option<OffsetDateTime> {
        lock(&self.0.waiting).as_ref().filter(|w| Instant::now() < w.until).map(|w| w.expires_at)
    }

    pub(crate) fn waiting_code(&self) -> Option<PairingCode> {
        lock(&self.0.waiting).as_ref().filter(|w| Instant::now() < w.until).map(|w| w.code.clone())
    }

    /// Uses `code` up: true for one caller only, and only while it is the code that waits.
    pub(crate) fn use_code(&self, code: &PairingCode) -> bool {
        let mut waiting = lock(&self.0.waiting);
        let good = waiting.as_ref().is_some_and(|w| w.code == *code && Instant::now() < w.until);
        if good {
            *waiting = None;
        }
        good
    }

    // --- the connection ---------------------------------------------------------------------------

    /// What the connected helper says about itself.
    pub fn connected(&self) -> Option<HelperInfo> {
        lock(&self.0.link).as_ref().map(|l| l.info.clone())
    }

    /// Takes over from any earlier connection, which then ends. The receiver is what to send.
    pub(crate) fn attach(
        &self,
        helper_id: &str,
        info: HelperInfo,
    ) -> (String, mpsc::UnboundedReceiver<ToHelper>) {
        let (out, outgoing) = mpsc::unbounded_channel();
        let number = new_id();
        let link = Link {
            number: number.clone(),
            helper_id: helper_id.to_owned(),
            info,
            out,
            calls: HashMap::new(),
            next_id: 1,
        };
        let earlier = lock(&self.0.link).replace(link);
        self.lose(earlier);
        (number, outgoing)
    }

    /// The connection `number` ended. One that replaced it isn't touched.
    pub(crate) fn detach(&self, number: &str) {
        let ended = {
            let mut link = lock(&self.0.link);
            if link.as_ref().is_some_and(|l| l.number == number) { link.take() } else { None }
        };
        self.lose(ended);
    }

    /// Dropping the link ends its socket once what is queued has been sent, and tells every caller.
    fn lose(&self, link: Option<Link>) {
        for (_, running) in link.into_iter().flat_map(|l| l.calls) {
            self.write_end(running.record, FailureCode::ConnectionLost.as_str());
        }
    }

    /// The operator disconnects in Settings: the helper is forgotten here and told to forget. `false`
    /// when none was paired.
    pub async fn disconnect(&self) -> Result<bool, audit::AuditError> {
        let mut tx = self.0.db.begin().await?;
        let gone = store::delete(&mut tx, None, "heimdall").await?;
        tx.commit().await?;
        // The row went first, so a connection made in between finds none and ends itself.
        let link = lock(&self.0.link).take();
        if let Some(link) = &link {
            let _ = link.out.send(ToHelper::Forget);
        }
        self.lose(link);
        Ok(gone.is_some())
    }

    // --- calls ------------------------------------------------------------------------------------

    /// Asks the helper for `input`'s action.
    pub async fn call<A: Action>(&self, caller: Caller, input: &A) -> Result<Call<A>, Failure> {
        let input = serde_json::to_value(input)
            .map_err(|e| Failure::new(FailureCode::Internal, format!("the request can't be written: {e}")))?;
        Ok(Call { raw: self.call_raw(caller, A::NAME, input).await?, action: PhantomData })
    }

    /// [`Hub::call`] by name, for code that only passes a request on.
    pub async fn call_raw(&self, caller: Caller, action: &str, input: Value) -> Result<RawCall, Failure> {
        let Some((number, helper_id)) =
            lock(&self.0.link).as_ref().map(|l| (l.number.clone(), l.helper_id.clone()))
        else {
            return Err(self.why_not_connected().await);
        };
        let record = Record {
            caller,
            helper_id,
            action: action.to_owned(),
            request: new_id(),
            started: Instant::now(),
        };
        self.write(record.entry("helper.action")).await.map_err(|e| {
            tracing::error!(module = "helper", error = %e, "helper.audit_failed");
            Failure::new(FailureCode::Internal, "the request can't be written to the audit log")
        })?;
        let (parts, received) = mpsc::channel(WAITING_PARTS);
        let overrun = Arc::new(AtomicBool::new(false));
        let mut link = lock(&self.0.link);
        let Some(l) = link.as_mut().filter(|l| l.number == number) else {
            drop(link);
            self.write_end(record, FailureCode::ConnectionLost.as_str());
            return Err(connection_lost());
        };
        let id = l.next_id;
        l.next_id += 1;
        l.calls.insert(id, Running { parts, overrun: Arc::clone(&overrun), record });
        // A socket that has just ended takes the call with it in `detach`.
        let _ = l.out.send(ToHelper::Request { id, action: action.to_owned(), input });
        let cancel = l.out.clone();
        Ok(RawCall { id, parts: received, overrun, cancel: Some(cancel) })
    }

    /// [`Hub::call_raw`] to its end.
    async fn output_of(&self, caller: Caller, action: &str, input: Value) -> Result<Value, Failure> {
        let mut call = self.call_raw(caller, action, input).await?;
        loop {
            if let Step::Done(output) = call.next().await? {
                return Ok(output);
            }
        }
    }

    async fn why_not_connected(&self) -> Failure {
        let paired = async { store::current(&mut *self.0.db.acquire().await?).await };
        match paired.await {
            Ok(None) => Failure::new(
                FailureCode::NotPaired,
                "no local helper is connected to Heimdall; connect one in Settings",
            ),
            Ok(Some(_)) => Failure::new(
                FailureCode::NotConnected,
                "the local helper isn't running; start `heimdall-helper run` on your computer",
            ),
            Err(e) => {
                tracing::error!(module = "helper", error = %e, "helper.lookup_failed");
                Failure::new(FailureCode::Internal, "the local helper can't be looked up")
            }
        }
    }

    pub(crate) fn event(&self, number: &str, id: u64, event: Value) {
        let mut link = lock(&self.0.link);
        let Some(l) = link.as_mut().filter(|l| l.number == number) else { return };
        let Some(running) = l.calls.get(&id) else { return };
        // A caller that is gone has already cancelled.
        if let Err(mpsc::error::TrySendError::Full(_)) = running.parts.try_send(Part::Event(event))
            && !running.overrun.swap(true, Ordering::Relaxed)
        {
            tracing::warn!(module = "helper", action = %running.record.action, "helper.caller_too_slow");
            let _ = l.out.send(ToHelper::Cancel { id });
        }
    }

    pub(crate) fn end(&self, number: &str, id: u64, answer: Result<Value, Failure>) {
        let running = {
            let mut link = lock(&self.0.link);
            link.as_mut().filter(|l| l.number == number).and_then(|l| l.calls.remove(&id))
        };
        let Some(running) = running else { return };
        let outcome = answer.as_ref().map_or_else(|f| f.code.as_str(), |_| "done");
        // With no room left the caller learns of the end from the closed channel.
        let _ = running.parts.try_send(match answer {
            Ok(output) => Part::Done(output),
            Err(failure) => Part::Failed(failure),
        });
        self.write_end(running.record, outcome);
    }

    // --- the audit log ----------------------------------------------------------------------------

    async fn write(&self, entry: Entry) -> Result<(), audit::AuditError> {
        let mut tx = self.0.db.begin().await?;
        audit::append(&mut tx, entry).await?;
        Ok(tx.commit().await?)
    }

    fn write_end(&self, record: Record, outcome: &'static str) {
        let hub = self.clone();
        let ms = u64::try_from(record.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let entry = record.entry("helper.action_ended").detail("outcome", outcome).detail("duration_ms", ms);
        tokio::spawn(async move {
            if let Err(e) = hub.write(entry).await {
                tracing::error!(module = "helper", error = %e, "helper.audit_failed");
            }
        });
    }
}

/// How the subscriptions that run on the operator's computer are asked (AI-014).
#[async_trait]
impl HelperDesk for Hub {
    async fn call(&self, caller: &HelperCaller, action: &str, input: Value) -> Result<Value, Failure> {
        let HelperCaller { actor, case_id } = caller.clone();
        self.output_of(Caller { actor, case_id }, action, input).await
    }
}

impl Record {
    fn entry(&self, what: &str) -> Entry {
        let entry = Entry::new(&self.caller.actor, what)
            .subject("helper", &self.helper_id)
            .detail("action", self.action.as_str())
            .detail("request", self.request.as_str());
        match &self.caller.case_id {
            Some(case) => entry.case(case),
            None => entry,
        }
    }
}

fn connection_lost() -> Failure {
    Failure::new(FailureCode::ConnectionLost, "the connection to the local helper ended before it answered")
}

/// The next thing that came from a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Step<E, O> {
    Event(E),
    /// The end; there is nothing after it.
    Done(O),
}

/// A call under way. Dropping it before its end cancels it: the helper stops the work and removes its
/// container.
pub struct RawCall {
    id: u64,
    parts: mpsc::Receiver<Part>,
    overrun: Arc<AtomicBool>,
    /// Gone once the call has ended.
    cancel: Option<mpsc::UnboundedSender<ToHelper>>,
}

impl RawCall {
    /// Waits for the next part. After [`Step::Done`] or a failure the call is over.
    pub async fn next(&mut self) -> Result<Step<Value, Value>, Failure> {
        let part = self.parts.recv().await;
        if let Some(Part::Event(event)) = part {
            return Ok(Step::Event(event));
        }
        self.cancel = None;
        match part {
            Some(Part::Done(output)) => Ok(Step::Done(output)),
            Some(Part::Failed(failure)) => Err(failure),
            _ if self.overrun.load(Ordering::Relaxed) => Err(Failure::new(
                FailureCode::Internal,
                "the local helper answered faster than Heimdall could take it",
            )),
            _ => Err(connection_lost()),
        }
    }

    /// Sends a message to the action, for one that takes them ([`Interactive`]). Only after its first
    /// event, so that a helper that doesn't know the action never gets one. Lost once the call is over.
    pub fn say(&self, message: Value) {
        if let Some(out) = &self.cancel {
            let _ = out.send(ToHelper::Message { id: self.id, message });
        }
    }
}

impl Drop for RawCall {
    fn drop(&mut self) {
        if let Some(out) = self.cancel.take() {
            let _ = out.send(ToHelper::Cancel { id: self.id });
        }
    }
}

/// [`RawCall`] with the action's own types.
pub struct Call<A: Action> {
    raw: RawCall,
    action: PhantomData<fn() -> A>,
}

impl<A: Action> Call<A> {
    pub async fn next(&mut self) -> Result<Step<A::Event, A::Output>, Failure> {
        let unreadable = |e: serde_json::Error| {
            tracing::warn!(module = "helper", action = A::NAME, error = %e, "helper.unreadable_answer");
            Failure::new(
                FailureCode::Internal,
                "the local helper's answer can't be read; is its version the one this Heimdall came with?",
            )
        };
        Ok(match self.raw.next().await? {
            Step::Event(event) => Step::Event(serde_json::from_value(event).map_err(unreadable)?),
            Step::Done(output) => Step::Done(serde_json::from_value(output).map_err(unreadable)?),
        })
    }

    /// Waits for the end and leaves out what is streamed.
    pub async fn output(mut self) -> Result<A::Output, Failure> {
        loop {
            if let Step::Done(output) = self.next().await? {
                return Ok(output);
            }
        }
    }
}

impl<A: Interactive> Call<A> {
    /// [`RawCall::say`] with the action's own type.
    pub fn say(&self, message: &A::Message) {
        match serde_json::to_value(message) {
            Ok(message) => self.raw.say(message),
            // The error, never the message: it may be what the operator typed.
            Err(e) => tracing::error!(module = "helper", action = A::NAME, error = %e, "helper.unwritable"),
        }
    }
}
