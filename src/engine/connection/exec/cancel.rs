//! Cooperative cancellation for attached exec sessions.
//!
//! An attached session blocks on the daemon's output stream, which only ends
//! when the container dies or the stream closes. A token lets the caller of
//! the session ask it to stop — for example, when a token-refresh failure has
//! torn down the sandbox but the engine has not yet reported the container
//! gone, so the attached work would otherwise wait indefinitely.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// A clone-able request to stop an attached session.
///
/// The token is one-shot: once [`CancelToken::cancel`] runs, every waiter
/// resolves and future waiters return at once.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl PartialEq for CancelToken {
    /// Two tokens are equal when they observe the same cancellation state.
    /// The shared handles make an identity comparison meaningless, so this
    /// compares the flag that callers actually care about.
    fn eq(&self, other: &Self) -> bool {
        self.is_cancelled() == other.is_cancelled()
    }
}

impl Eq for CancelToken {}

impl CancelToken {
    /// Create a token that has not been cancelled.
    #[cfg(any(feature = "internal", feature = "experimental", test))]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation, waking every current and future waiter.
    #[cfg(any(feature = "internal", feature = "experimental", test))]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        // `notify_waiters` wakes everyone currently registered; the flag above
        // covers a waiter that starts after this call.
        self.notify.notify_waiters();
    }

    /// Return whether cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Resolve once cancellation has been requested, or immediately if it
    /// already has been.
    pub async fn cancelled(&self) {
        // Register interest before checking the flag so a `cancel` racing with
        // this call cannot slip between the two.
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

#[cfg(any(feature = "internal", feature = "experimental", test))]
impl super::EngineConnector {
    /// Execute a command with a cancellation token that stops an attached
    /// session when it fires.
    ///
    /// Used by the agent lifecycle so a token-refresh failure can end the
    /// attached exec even when the sandbox cannot be stopped or removed.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`super::EngineConnector::exec`].
    pub fn exec_with_cancel<C: super::ContainerExecClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        request: &super::ExecRequest,
        cancel: CancelToken,
    ) -> Result<super::ExecResult, crate::error::PodbotError> {
        let options =
            super::session::ExecSessionOptions::from_composition().with_cancel_token(Some(cancel));
        super::block_on_runtime(runtime, async {
            Self::exec_async_with_options(client, request, options).await
        })
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the cancellation token.

    use super::*;

    #[tokio::test]
    async fn cancelling_wakes_a_waiter() {
        let token = CancelToken::new();
        let waiter = token.clone();

        let handle = tokio::spawn(async move { waiter.cancelled().await });
        token.cancel();

        handle
            .await
            .expect("the waiter should complete after cancel");
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn a_fresh_token_is_not_cancelled() {
        assert!(!CancelToken::new().is_cancelled());
    }

    #[tokio::test]
    async fn waiting_on_an_already_cancelled_token_returns_at_once() {
        let token = CancelToken::new();
        token.cancel();

        // No suspension: `cancelled` sees the flag and returns immediately.
        tokio::time::timeout(std::time::Duration::from_secs(1), token.cancelled())
            .await
            .expect("an already-cancelled token must not block");
    }
}
