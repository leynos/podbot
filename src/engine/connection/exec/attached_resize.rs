//! Terminal-resize initialization for attached exec sessions.
//!
//! Split from `attached` so the resize-signal setup and the initial-size
//! application stay together, apart from the output forwarding loop.

use super::terminal::{
    TerminalSizeProvider, log_resize_skipped_without_tty, maybe_sigwinch_listener,
    resize_exec_to_current_terminal_async,
};
use super::{ContainerExecClient, ExecRequest};
use crate::error::PodbotError;

/// Prepare the resize signal listener before applying the initial terminal
/// size.
/// For example, a Unix TTY session returns its listener after initial resizing.
#[cfg(unix)]
pub(super) async fn initialize_resize_handling_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    request: &ExecRequest,
    exec_id: &str,
    size_provider: &P,
) -> Result<Option<tokio::signal::unix::Signal>, PodbotError> {
    let sigwinch = maybe_sigwinch_listener(request)?;
    maybe_resize_exec_async(client, request, exec_id, size_provider).await?;
    Ok(sigwinch)
}

#[cfg(not(unix))]
pub(super) async fn initialize_resize_handling_async<
    C: ContainerExecClient,
    P: TerminalSizeProvider,
>(
    client: &C,
    request: &ExecRequest,
    exec_id: &str,
    size_provider: &P,
) -> Result<(), PodbotError> {
    maybe_resize_exec_async(client, request, exec_id, size_provider).await
}

/// Apply the current host size only when the request allocates a TTY.
/// For example, a non-TTY request succeeds without calling the resize client.
async fn maybe_resize_exec_async<C: ContainerExecClient, P: TerminalSizeProvider>(
    client: &C,
    request: &ExecRequest,
    exec_id: &str,
    size_provider: &P,
) -> Result<(), PodbotError> {
    if request.tty() {
        resize_exec_to_current_terminal_async(
            client,
            request.container_id(),
            exec_id,
            size_provider,
        )
        .await?;
    } else {
        log_resize_skipped_without_tty(request);
    }

    Ok(())
}
