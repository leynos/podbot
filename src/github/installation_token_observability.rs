//! Metrics, logs, and error classification for installation-token acquisition.
//!
//! The observability module consumes [`AcquisitionOutcome`] values and reports
//! low-cardinality metrics and non-secret diagnostics. Keeping these side
//! effects here leaves request orchestration and expiry decisions free of
//! metric and log calls.

use std::time::Duration;

use tracing::warn;

use crate::error::GitHubError;
use crate::github::classify::classify_github_api_error;

use super::InstallationAccessToken;
use super::acquisition::AcquisitionOutcome;
use super::expiry::ExpiryRejection;

/// Status label for the Octocrab installation-token request outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TokenRequestStatus {
    /// The Octocrab request returned a token.
    Success,
    /// The Octocrab request failed.
    Failure,
}

impl TokenRequestStatus {
    const fn label(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
        }
    }
}

/// Reports an acquisition outcome and converts it into the adapter result.
///
/// Success and failure counters reflect the Octocrab request outcome, not
/// post-request metadata or expiry rejections. An expiry rejection also
/// increments the dedicated expiry-rejection counter and emits a structured
/// warning with non-secret timing fields.
///
/// # Errors
///
/// Returns [`GitHubError::TokenAcquisitionFailed`] when the expiry buffer,
/// token request, or timing metadata fails. Returns
/// [`GitHubError::TokenExpired`] when the acquired token's expiry falls at or
/// within the configured buffer of the effective post-request time.
///
/// # Examples
///
/// ```ignore
/// let outcome = acquire_with_clock(&SystemClock, Duration::from_secs(300), request).await;
/// let token = finish_acquisition(outcome, 42, Duration::from_secs(300))?;
/// assert!(token.expires_at() > token.acquired_at());
/// ```
pub(super) fn finish_acquisition(
    outcome: AcquisitionOutcome,
    installation_id: u64,
    expiry_buffer: Duration,
) -> Result<InstallationAccessToken, GitHubError> {
    match outcome {
        AcquisitionOutcome::Acquired {
            token,
            request_elapsed,
        } => {
            record_token_acquisition_metrics(TokenRequestStatus::Success, request_elapsed);
            token.log_timing(installation_id, expiry_buffer);
            Ok(token)
        }
        AcquisitionOutcome::RequestFailed {
            error,
            request_elapsed,
        } => {
            record_token_acquisition_metrics(TokenRequestStatus::Failure, request_elapsed);
            warn_token_acquisition_failure(
                installation_id,
                expiry_buffer,
                request_elapsed,
                error.as_ref(),
            );
            Err(classify_token_error(error.as_ref()))
        }
        AcquisitionOutcome::MetadataFailed {
            error,
            request_elapsed,
        } => {
            record_token_acquisition_metrics(TokenRequestStatus::Success, request_elapsed);
            Err(error)
        }
        AcquisitionOutcome::Expired {
            rejection,
            request_elapsed,
        } => {
            record_token_acquisition_metrics(TokenRequestStatus::Success, request_elapsed);
            record_token_expiry_rejection();
            warn_token_expired(installation_id, expiry_buffer, &rejection);
            Err(GitHubError::TokenExpired)
        }
        AcquisitionOutcome::InvalidBuffer { error } => Err(error),
    }
}

/// Records the outcome and duration of an Octocrab installation-token request.
fn record_token_acquisition_metrics(status: TokenRequestStatus, elapsed: Duration) {
    metrics::counter!(
        "podbot.github.installation_token.acquisitions.total",
        "operation" => "installation_token",
        "status" => status.label(),
    )
    .increment(1);
    metrics::histogram!(
        "podbot.github.installation_token.latency_seconds",
        "operation" => "installation_token",
        "status" => status.label(),
    )
    .record(elapsed.as_secs_f64());
}

/// Records that the expiry guard rejected an acquired token.
fn record_token_expiry_rejection() {
    metrics::counter!(
        "podbot.github.installation_token.expiry_rejections.total",
        "operation" => "installation_token",
    )
    .increment(1);
}

/// Warns that an acquired token fell at or within the expiry buffer.
fn warn_token_expired(installation_id: u64, expiry_buffer: Duration, rejection: &ExpiryRejection) {
    warn!(
        installation_id,
        expiry_buffer_seconds = expiry_buffer.as_secs(),
        error_category = "token_expired",
        acquired_at = ?rejection.acquired_at,
        expires_at = ?rejection.expires_at,
        now = ?rejection.now,
        "rejected GitHub App installation token because it expires within the configured buffer"
    );
}

/// Warns about a failed Octocrab installation-token request.
fn warn_token_acquisition_failure(
    installation_id: u64,
    expiry_buffer: Duration,
    elapsed: Duration,
    error: &octocrab::Error,
) {
    let is_timeout = is_timeout_error(error);
    if is_timeout {
        metrics::counter!(
            "podbot.github.installation_token.timeout_failures.total",
            "operation" => "installation_token",
        )
        .increment(1);
    }
    warn!(
        installation_id,
        expiry_buffer_seconds = expiry_buffer.as_secs(),
        elapsed_seconds = elapsed.as_secs_f64(),
        is_timeout,
        error = %error,
        "failed to acquire GitHub App installation token"
    );
}

/// Detects whether an Octocrab error wraps a transport timeout.
fn is_timeout_error(error: &octocrab::Error) -> bool {
    match error {
        octocrab::Error::Service { source, .. } => source
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_error| io_error.kind() == std::io::ErrorKind::TimedOut),
        _ => false,
    }
}

/// Classifies an Octocrab error produced while acquiring an installation token.
///
/// GitHub API rejections receive a `GitHub rejected installation token
/// acquisition` prefix. Other failures use the message from
/// [`classify_github_api_error`]. The original error is borrowed, so callers
/// can still inspect it for timeout handling or diagnostics.
///
/// # Returns
///
/// A [`GitHubError::TokenAcquisitionFailed`] containing the classified message.
///
/// # Examples
///
/// ```ignore
/// let classified = classify_token_error(&error);
/// assert!(matches!(
///     classified,
///     GitHubError::TokenAcquisitionFailed { .. }
/// ));
/// // `error` remains available for subsequent diagnostics.
/// ```
fn classify_token_error(error: &octocrab::Error) -> GitHubError {
    let is_github_response = matches!(error, octocrab::Error::GitHub { .. });
    let message = classify_github_api_error(error).to_string();

    if is_github_response {
        GitHubError::TokenAcquisitionFailed {
            message: format!("GitHub rejected installation token acquisition: {message}"),
        }
    } else {
        GitHubError::TokenAcquisitionFailed { message }
    }
}

#[cfg(test)]
#[path = "installation_token_observability_tests.rs"]
mod tests;
