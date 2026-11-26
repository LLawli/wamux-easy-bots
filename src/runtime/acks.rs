//! Waiting for WhatsApp to acknowledge a sent message, so the next one goes
//! out only after it (docs/contract.md, "ordered").
//!
//! wamux answers a send when the message left, not when the server took it;
//! the server's acknowledgement arrives later as an event. It can arrive
//! before the send call returns, so acks nobody waits for yet are kept for a
//! while.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::event::ServerAck;

/// How long a sent message may go unacknowledged before the run fails.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(15);

/// Acks kept for a waiter that has not asked yet. Older ones are dropped.
const EARLY_ACKS: usize = 1_000;

type AckResult = Result<(), String>;

#[derive(Default)]
pub struct Acks {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    waiters: HashMap<String, oneshot::Sender<AckResult>>,
    early: HashMap<String, AckResult>,
    early_order: VecDeque<String>,
}

impl Acks {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An ack from the event stream.
    pub fn arrived(&self, ack: &ServerAck) {
        let result = match &ack.error {
            None => Ok(()),
            Some(code) => Err(format!(
                "WhatsApp refused message {} (error {code})",
                ack.id
            )),
        };
        let mut inner = self.lock();
        if let Some(waiter) = inner.waiters.remove(&ack.id) {
            // A waiter that gave up (timeout) is gone; nothing to tell.
            let _ = waiter.send(result);
            return;
        }
        if inner.early.insert(ack.id.clone(), result).is_none() {
            inner.early_order.push_back(ack.id.clone());
        }
        if inner.early_order.len() > EARLY_ACKS
            && let Some(oldest) = inner.early_order.pop_front()
        {
            inner.early.remove(&oldest);
        }
    }

    /// Waits for the ack of message `id`.
    pub async fn wait(&self, id: &str, timeout: Duration) -> AckResult {
        let receiver = {
            let mut inner = self.lock();
            if let Some(result) = inner.early.remove(id) {
                return result;
            }
            let (sender, receiver) = oneshot::channel();
            inner.waiters.insert(id.to_owned(), sender);
            receiver
        };
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(format!("stopped waiting for the ack of message {id}")),
            Err(_) => {
                self.lock().waiters.remove(id);
                Err(format!(
                    "WhatsApp did not acknowledge message {id} within {}s",
                    timeout.as_secs()
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn ack(id: &str, error: Option<&str>) -> ServerAck {
        ServerAck {
            id: id.into(),
            class: "message".into(),
            error: error.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn an_ack_that_came_first_is_kept_for_the_waiter() {
        let acks = Acks::default();
        acks.arrived(&ack("M1", None));
        assert_eq!(acks.wait("M1", ACK_TIMEOUT).await, Ok(()));
    }

    #[tokio::test]
    async fn a_waiter_is_woken_by_its_ack() {
        let acks = Arc::new(Acks::default());
        let waiting = tokio::spawn({
            let acks = Arc::clone(&acks);
            async move { acks.wait("M1", ACK_TIMEOUT).await }
        });
        tokio::task::yield_now().await;
        while acks.lock().waiters.is_empty() {
            tokio::task::yield_now().await;
        }
        acks.arrived(&ack("M1", None));
        assert_eq!(waiting.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn a_refusal_is_an_error() {
        let acks = Acks::default();
        acks.arrived(&ack("M1", Some("479")));
        let err = acks.wait("M1", ACK_TIMEOUT).await.unwrap_err();
        assert!(err.contains("error 479"), "{err}");
    }

    #[tokio::test(start_paused = true)]
    async fn no_ack_in_time_is_an_error_and_leaves_no_waiter() {
        let acks = Acks::default();
        let err = acks.wait("M1", ACK_TIMEOUT).await.unwrap_err();
        assert!(err.contains("within 15s"), "{err}");
        assert!(acks.lock().waiters.is_empty());
    }

    #[test]
    fn early_acks_are_bounded() {
        let acks = Acks::default();
        for i in 0..=EARLY_ACKS {
            acks.arrived(&ack(&format!("M{i}"), None));
        }
        let inner = acks.lock();
        assert_eq!(inner.early.len(), EARLY_ACKS);
        assert!(!inner.early.contains_key("M0"));
    }
}
