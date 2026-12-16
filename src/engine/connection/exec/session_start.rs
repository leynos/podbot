//! Creating, starting, and dispatching an exec session's streams.
//!
//! The exec lifecycle has two halves: this module drives the daemon calls that
//! bring a session up and route its streams, and the caller then inspects the
//! exit status. Keeping the bring-up stages here gives each await a name, so a
//! reader can see that every one of them races cancellation rather than having
//! to hold four nested awaits in view at once.

use super::attached::run_attached_session_async;
use super::cancel::CancelToken;
use super::exit_inspection::race_cancel;
use super::helpers::{
    build_create_exec_options, build_start_exec_options, map_create_exec_error,
    map_start_exec_error,
};
use super::protocol::run_protocol_session_async_with_options;
use super::runtime_helpers::exec_failed;
use super::session::{ExecSessionOptions, protocol_session_options};
use super::terminal::TerminalSizeProvider;
use super::{ContainerExecClient, ExecMode, ExecRequest};

/// Bring a session up, returning its identifier and stream handles.
///
/// Both the create and start calls race `cancel`, so a sandbox that will not go
/// away cannot strand the caller in either await.
pub(super) async fn create_and_start_session<C: ContainerExecClient>(
    client: &C,
    request: &ExecRequest,
    cancel: Option<&CancelToken>,
) -> Result<(String, StartStreams), crate::error::PodbotError> {
    let exec_id = create_session(client, request, cancel).await?;
    let streams = start_session(client, request, cancel, &exec_id).await?;
    Ok((exec_id, streams))
}

/// Create the exec session, returning its identifier.
async fn create_session<C: ContainerExecClient>(
    client: &C,
    request: &ExecRequest,
    cancel: Option<&CancelToken>,
) -> Result<String, crate::error::PodbotError> {
    let created = race_cancel(
        cancel,
        request.container_id(),
        "create exec",
        client.create_exec(request.container_id(), build_create_exec_options(request)),
    )
    .await?
    .map_err(|error| map_create_exec_error(request.container_id(), error))?;
    Ok(created.id)
}

/// Start the exec session, returning the daemon's stream handles.
async fn start_session<C: ContainerExecClient>(
    client: &C,
    request: &ExecRequest,
    cancel: Option<&CancelToken>,
    exec_id: &str,
) -> Result<StartStreams, crate::error::PodbotError> {
    race_cancel(
        cancel,
        request.container_id(),
        "start exec",
        client.start_exec(exec_id, Some(build_start_exec_options(request))),
    )
    .await?
    .map_err(|error| map_start_exec_error(request.container_id(), error))
}

/// The stream handles the daemon returned for a started session.
pub(super) type StartStreams = bollard::exec::StartExecResults;

/// Everything needed to route a started session's streams, beyond the streams
/// themselves.
///
/// Gathered into one value so dispatch takes a single argument rather than
/// threading the client, request, identifiers, provider, options and token
/// through its signature individually.
pub(super) struct Dispatch<'a, C, P> {
    /// The exec client whose session is being routed.
    pub(super) client: &'a C,
    /// The request that created the session.
    pub(super) request: &'a ExecRequest,
    /// The daemon's identifier for the created session.
    pub(super) exec_id: &'a str,
    /// Supplies the terminal size for attached sessions.
    pub(super) size_provider: &'a P,
    /// Session options resolved at the composition boundary.
    pub(super) options: &'a ExecSessionOptions,
    /// Cancellation shared with an attached session, if the caller set one.
    pub(super) cancel: Option<&'a CancelToken>,
}

/// Dispatch the started session's streams according to the requested mode.
///
/// A mode/stream mismatch means the daemon answered a different request than
/// the one made, so it is reported rather than silently tolerated.
pub(super) async fn dispatch_session_streams<C, P>(
    dispatch: Dispatch<'_, C, P>,
    start_result: StartStreams,
) -> Result<(), crate::error::PodbotError>
where
    C: ContainerExecClient,
    P: TerminalSizeProvider,
{
    let Dispatch {
        client,
        request,
        exec_id,
        size_provider,
        options,
        cancel,
    } = dispatch;
    match (request.mode(), start_result) {
        (ExecMode::Attached, StartStreams::Attached { output, input }) => {
            run_attached_session_async(
                client,
                request,
                exec_id,
                output,
                input,
                size_provider,
                options.host_stdin_disabled(),
                cancel.cloned(),
            )
            .await
        }
        (ExecMode::Protocol, StartStreams::Attached { output, input }) => {
            run_protocol_session_async_with_options(
                request,
                output,
                input,
                protocol_session_options(options),
            )
            .await
        }
        (ExecMode::Attached | ExecMode::Protocol, StartStreams::Detached) => Err(exec_failed(
            request.container_id(),
            "daemon returned detached start result for requested exec mode",
        )),
        (ExecMode::Detached, StartStreams::Attached { .. }) => Err(exec_failed(
            request.container_id(),
            "daemon returned attached start result for detached mode",
        )),
        (ExecMode::Detached, StartStreams::Detached) => Ok(()),
    }
}
