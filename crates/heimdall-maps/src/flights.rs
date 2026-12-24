//! Fetches of whole groups of blocks ([`crate::cover`]), one at a time per group, however many tiles
//! of it are waited for.
//!
//! A fetch that has begun always runs to its end, whoever still waits: stopping when the view moves
//! on would tell the server when that was.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use heimdall_core::errors::AdapterError;
use tokio::sync::{Semaphore, watch};

/// Groups fetched at once.
const AT_ONCE: usize = 2;
/// A group still in the queue that nobody asked for in this long is dropped: the view moved on. The
/// API hears of a tile it still waits for at least every ten seconds (`tile_queue::RESULT_KEEP_S`).
const STILL_WANTED: Duration = Duration::from_secs(25);
/// How long a failure is answered before the group is tried again.
const FAILED_FOR: Duration = Duration::from_secs(15);

/// How a fetch is going; it changes whenever another part has been kept.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    parts: usize,
    pub done: Option<Result<(), AdapterError>>,
}

/// Tells those who wait that another part is there.
pub struct Reporter(watch::Sender<Progress>);

impl Reporter {
    pub fn part(&self) {
        self.0.send_modify(|p| p.parts += 1);
    }
}

struct Flight {
    progress: watch::Receiver<Progress>,
    wanted: Instant,
}

#[derive(Default)]
struct State {
    running: HashMap<String, Flight>,
    failed: HashMap<String, (Instant, AdapterError)>,
}

#[derive(Clone)]
pub struct Flights {
    state: Arc<Mutex<State>>,
    slots: Arc<Semaphore>,
}

impl Default for Flights {
    fn default() -> Self {
        Self { state: Arc::default(), slots: Arc::new(Semaphore::new(AT_ONCE)) }
    }
}

impl Flights {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Joins the fetch of `key`, or begins it with `work`. Its last failure, while that is fresh.
    pub fn join<F, Fut>(&self, key: &str, work: F) -> Result<watch::Receiver<Progress>, AdapterError>
    where
        F: FnOnce(Arc<Reporter>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), AdapterError>> + Send,
    {
        let mut state = self.state();
        state.failed.retain(|_, (at, _)| at.elapsed() < FAILED_FOR);
        if let Some(flight) = state.running.get_mut(key) {
            flight.wanted = Instant::now();
            return Ok(flight.progress.clone());
        }
        if let Some((_, error)) = state.failed.get(key) {
            return Err(error.clone());
        }
        let (tx, progress) = watch::channel(Progress::default());
        state.running.insert(key.to_owned(), Flight { progress: progress.clone(), wanted: Instant::now() });
        drop(state);
        let (flights, key) = (self.clone(), key.to_owned());
        tokio::spawn(async move {
            // Dropped last, also when `work` panics: the group can be asked for again.
            let landed = Landing { flights: flights.clone(), key: key.clone() };
            let reporter = Arc::new(Reporter(tx));
            let slot = flights.slots.clone().acquire_owned().await;
            let wanted = flights.state().running.get(&key).is_some_and(|f| f.wanted.elapsed() < STILL_WANTED);
            let result = if wanted { work(reporter.clone()).await } else { Ok(()) };
            drop(slot);
            if let Err(error) = &result {
                tracing::warn!(error = %error, "map.area_failed");
                flights.state().failed.insert(key, (Instant::now(), error.clone()));
            }
            drop(landed);
            reporter.0.send_modify(|p| p.done = Some(result));
        });
        Ok(progress)
    }
}

struct Landing {
    flights: Flights,
    key: String,
}

impl Drop for Landing {
    fn drop(&mut self) {
        self.flights.state().running.remove(&self.key);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn a_group_is_fetched_once_for_all_who_wait_and_a_failure_is_told_for_a_while() {
        let flights = Flights::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let begin = || {
            let runs = runs.clone();
            flights.join("a", move |_| async move {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                Err(AdapterError::source_unavailable("HTTP 502"))
            })
        };
        let (mut one, mut two) = (begin().unwrap(), begin().unwrap());
        for waiting in [&mut one, &mut two] {
            let end = waiting.wait_for(|p| p.done.is_some()).await.unwrap().done.clone().unwrap();
            assert!(end.unwrap_err().to_string().contains("502"));
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(begin().is_err(), "not tried again at once");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }
}
