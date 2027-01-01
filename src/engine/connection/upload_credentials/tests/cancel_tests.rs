//! Cancellation coverage for credential uploads.
//!
//! A daemon failure cancels credential upload while the request is pending.
//! These cases pin that the cancellation releases the host wait and that a
//! live token leaves the ordinary successful path unchanged.

use std::sync::Arc;
use std::time::Duration;

use camino::Utf8Path;
use rstest::rstest;

use super::*;
use crate::engine::CancelToken;
use crate::error::{ContainerError, PodbotError};

/// Create a `.claude` credential file under `host_home` so upload planning has
/// a payload to send.
fn write_claude_credentials(host_home: &Utf8Path) -> io::Result<()> {
    let claude_dir = host_home.join(".claude");
    create_dir(&claude_dir)?;
    write_file(&claude_dir.join("settings.json"), "{}\n")
}

/// Build an uploader whose single upload request never completes and announces
/// entry through `entered`.
fn pending_uploader(entered: Arc<tokio::sync::Notify>) -> MockUploader {
    let mut uploader = MockUploader::new();
    uploader
        .expect_upload_to_container()
        .times(1)
        .returning(move |_, _, _| {
            entered.notify_one();
            Box::pin(std::future::pending::<Result<(), bollard::errors::Error>>())
        });
    uploader
}

#[rstest]
fn cancelling_a_pending_upload_request_releases_the_host_wait(
    runtime: std::io::Result<tokio::runtime::Runtime>,
    host_home_dir: std::io::Result<(tempfile::TempDir, camino::Utf8PathBuf)>,
) -> std::io::Result<()> {
    let runtime_instance = runtime?;
    let (_tmp, host_home) = host_home_dir?;
    write_claude_credentials(&host_home)?;
    let request = CredentialUploadRequest::new("container-cancel", host_home, true, false);
    let entered = Arc::new(tokio::sync::Notify::new());
    let waiter = Arc::clone(&entered);
    let uploader = pending_uploader(entered);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    runtime_instance.spawn(async move {
        waiter.notified().await;
        trigger.cancel();
    });

    let result = runtime_instance
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                EngineConnector::upload_credentials_async_with_cancel(&uploader, &request, &cancel),
            )
            .await
        })
        .map_err(|_| io_error("cancellation must release the pending upload"))?;

    ensure(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::UploadFailed {
                ref container_id,
                ref message,
            })) if container_id == "container-cancel" && message.contains("cancelled")
        ),
        format!("expected cancelled UploadFailed, got {result:?}"),
    )
}

#[rstest]
fn an_uncancelled_upload_with_cancel_still_completes(
    runtime: std::io::Result<tokio::runtime::Runtime>,
    host_home_dir: std::io::Result<(tempfile::TempDir, camino::Utf8PathBuf)>,
) -> std::io::Result<()> {
    let runtime_instance = runtime?;
    let (_tmp, host_home) = host_home_dir?;
    write_claude_credentials(&host_home)?;
    let request = CredentialUploadRequest::new("container-ok", host_home, true, false);
    let (uploader, captured) = successful_uploader();
    let cancel = CancelToken::new();

    let upload = runtime_instance
        .block_on(EngineConnector::upload_credentials_async_with_cancel(
            &uploader, &request, &cancel,
        ))
        .map_err(|error| io_error(format!("upload should complete: {error}")))?;

    let expected_paths = [String::from("/root/.claude")];
    ensure(
        upload.expected_container_paths() == expected_paths.as_slice(),
        format!(
            "expected uploaded paths {expected_paths:?}, got {:?}",
            upload.expected_container_paths()
        ),
    )?;
    ensure(
        captured_call(&captured)?.call_count == 1,
        "expected one upload call when the token is live",
    )
}
