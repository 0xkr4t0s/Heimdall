//! `ctx.cancelled`: the run's cancellation flag (an `asyncio.Event` in the reference). The runner
//! sets it when the operator cancels; adapters check it between steps and never block for more than
//! 10 s without looking (04 §3 rule 5).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// A flag that is set once and stays set. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct Cancelled {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    set: AtomicBool,
    notify: Notify,
}

impl Cancelled {
    pub fn new() -> Self {
        Self::default()
    }

    /// `is_set()`.
    pub fn is_set(&self) -> bool {
        self.inner.set.load(Ordering::SeqCst)
    }

    /// `set()`: wakes every waiter.
    pub fn set(&self) {
        self.inner.set.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    /// `await wait()`: returns once the flag is set (at once if it already is).
    pub async fn wait(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_set() {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn waiters_wake_when_the_flag_is_set() {
        let flag = Cancelled::new();
        let waiter = tokio::spawn({
            let flag = flag.clone();
            async move { flag.wait().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!flag.is_set());
        flag.set();
        tokio::time::timeout(Duration::from_secs(1), waiter).await.unwrap().unwrap();
        // Set stays set.
        tokio::time::timeout(Duration::from_millis(50), flag.wait()).await.unwrap();
    }
}
