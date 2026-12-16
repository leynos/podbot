//! Terminal-resize initialization for attached exec sessions.
//!
//! Split from `attached` so the resize-signal setup and the initial-size
//! application stay together, apart from the output forwarding loop.

use super::cancel::CancelToken;
use super::exit_inspection::race_cancel;
#[cfg(unix)]
use super::terminal::maybe_sigwinch_listener;
use super::terminal::{
    TerminalSizeProvider, log_resize_skipped_without_tty, resize_exec_to_current_terminal_async,
};
use super::{ContainerExecClient, ExecRequest};
use crate::error::PodbotError;

/// One attached session's identity, gathered for the resize helpers.
///
/// The resize calls need the request, the exec identifier, and the token that
/// can interrupt them; passing them as one value keeps each signature within
/// Clippy's argument budget.
#[derive(Clone, Copy)]
pub(super) struct ResizeTarget<'a> {
    /// The attached request that allocated the session.
    pub(super) request: &'a ExecRequest,
    /// The daemon's identifier for the session.
    pub(super) exec_id: &'a str,
    /// Cancellation that stops a stalled resize.
    pub(super) cancel: Option<&'a CancelToken>,
}

/// Prepare the resize signal listener before applying the initial terminal
/// size.
/// For example, a Unix TTY session returns its listener after initial resizing.
///
/// The initial resize races cancellation like every other stallable await in
/// the session, so a resize request the daemon never answers cannot hold the
/// session open before its output loop has even started.
#[cfg(unix)]
pub(super) async fn initialize_resize_handling_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    target: ResizeTarget<'_>,
    size_provider: &P,
) -> Result<Option<tokio::signal::unix::Signal>, PodbotError> {
    let sigwinch = maybe_sigwinch_listener(target.request)?;
    race_cancel(
        target.cancel,
        target.request.container_id(),
        "initial terminal resize",
        maybe_resize_exec_async(client, target, size_provider),
    )
    .await??;
    Ok(sigwinch)
}

#[cfg(not(unix))]
pub(super) async fn initialize_resize_handling_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    target: ResizeTarget<'_>,
    size_provider: &P,
) -> Result<(), PodbotError> {
    race_cancel(
        target.cancel,
        target.request.container_id(),
        "initial terminal resize",
        maybe_resize_exec_async(client, target, size_provider),
    )
    .await?
}

/// Apply the current host size only when the request allocates a TTY.
/// For example, a non-TTY request succeeds without calling the resize client.
async fn maybe_resize_exec_async<C: ContainerExecClient, P: TerminalSizeProvider>(
    client: &C,
    target: ResizeTarget<'_>,
    size_provider: &P,
) -> Result<(), PodbotError> {
    if target.request.tty() {
        resize_exec_to_current_terminal_async(
            client,
            target.request.container_id(),
            target.exec_id,
            size_provider,
        )
        .await?;
    } else {
        log_resize_skipped_without_tty(target.request);
    }

    Ok(())
}
