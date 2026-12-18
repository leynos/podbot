//! GitHub App installation-token acquisition.
//!
//! This module owns the adapter boundary for short-lived GitHub App
//! installation access tokens. It converts Octocrab's secret token type into a
//! Podbot-owned value that exposes the token string only through an explicit
//! accessor and keeps non-secret expiry metadata available for logging and
//! refresh scheduling.

use std::fmt;
use std::time::{Duration, Instant, SystemTime};

use octocrab::Octocrab;
use secrecy::ExposeSecret;
use tracing::{info, warn};

use crate::error::GitHubError;
use crate::github::classify::classify_github_api_error;

const GITHUB_INSTALLATION_TOKEN_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// A GitHub App installation token and its non-secret scheduling metadata.
#[derive(Clone, Eq, PartialEq)]
pub struct InstallationAccessToken {
    token: String,
    acquired_at: SystemTime,
    expires_at: SystemTime,
    refresh_after: SystemTime,
}

impl InstallationAccessToken {
    /// Creates a token value from an explicit token string and timing metadata.
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError::TokenAcquisitionFailed`] if the expiry time or
    /// refresh time cannot be represented for the supplied clock values.
    pub fn new(
        token: String,
        acquired_at: SystemTime,
        expiry_buffer: Duration,
    ) -> Result<Self, GitHubError> {
        let expires_at = acquired_at
            .checked_add(GITHUB_INSTALLATION_TOKEN_LIFETIME)
            .ok_or_else(|| GitHubError::TokenAcquisitionFailed {
                message: String::from(
                    "failed to compute installation token metadata: expiry time overflowed",
                ),
            })?;
        Self::from_metadata(token, acquired_at, expires_at, expiry_buffer)
    }

    /// Creates a token value from explicit metadata.
    ///
    /// This constructor is primarily useful for tests and adapter seams that
    /// already know the expiry time.
    ///
    /// # Errors
    ///
    /// Returns [`GitHubError::TokenAcquisitionFailed`] if the expiry or
    /// refresh metadata is not internally consistent.
    pub fn from_metadata(
        token: String,
        acquired_at: SystemTime,
        expires_at: SystemTime,
        expiry_buffer: Duration,
    ) -> Result<Self, GitHubError> {
        if expires_at.duration_since(acquired_at).is_err() {
            return Err(GitHubError::TokenAcquisitionFailed {
                message: String::from(
                    "failed to compute installation token metadata: expiry time precedes acquisition time",
                ),
            });
        }

        let refresh_after = expires_at.checked_sub(expiry_buffer).ok_or_else(|| {
            GitHubError::TokenAcquisitionFailed {
                message: String::from(
                    "failed to compute installation token metadata: refresh time underflowed",
                ),
            }
        })?;

        if refresh_after.duration_since(acquired_at).is_err() {
            return Err(GitHubError::TokenAcquisitionFailed {
                message: String::from(
                    "failed to compute installation token metadata: refresh time precedes acquisition time",
                ),
            });
        }

        Ok(Self {
            token,
            acquired_at,
            expires_at,
            refresh_after,
        })
    }

    /// Returns the token string for Git credential delivery.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Returns when Podbot acquired the token.
    #[must_use]
    pub const fn acquired_at(&self) -> SystemTime {
        self.acquired_at
    }

    /// Returns the conservative expiry time for refresh scheduling.
    #[must_use]
    pub const fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    /// Returns when refresh should begin, after applying the configured buffer.
    #[must_use]
    pub const fn refresh_after(&self) -> SystemTime {
        self.refresh_after
    }

    /// Logs token timing metadata without exposing the token value.
    pub fn log_timing(&self, installation_id: u64, expiry_buffer: Duration) {
        info!(
            installation_id,
            acquired_at = ?self.acquired_at,
            expires_at = ?self.expires_at,
            refresh_after = ?self.refresh_after,
            expiry_buffer_seconds = expiry_buffer.as_secs(),
            "acquired GitHub App installation token"
        );
    }
}

impl fmt::Debug for InstallationAccessToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InstallationAccessToken")
            .field("token", &"<redacted>")
            .field("acquired_at", &self.acquired_at)
            .field("expires_at", &self.expires_at)
            .field("refresh_after", &self.refresh_after)
            .finish()
    }
}

/// Acquires a GitHub App installation token from the configured installation.
///
/// `expiry_buffer` controls how long before expiry the token should be
/// refreshed. The returned value keeps its timing metadata and redacts the
/// token from its `Debug` output.
///
/// # Errors
///
/// Returns [`GitHubError::TokenAcquisitionFailed`] when the expiry buffer
/// cannot be represented by Chrono, Octocrab cannot acquire a token, or token
/// timing metadata cannot be computed. Returns [`GitHubError::TokenExpired`]
/// when the acquired token's expiry is at or within the configured buffer of
/// the post-request clock sample.
///
/// # Examples
///
/// A successful call returns a token whose refresh time precedes expiry:
///
/// ```ignore
/// let token = acquire_with_octocrab_installation(
///     &installation,
///     installation_id,
///     Duration::from_secs(60),
/// )
/// .await?;
///
/// assert!(token.refresh_after() < token.expires_at());
/// ```
pub(super) async fn acquire_with_octocrab_installation(
    installation: &Octocrab,
    installation_id: u64,
    expiry_buffer: Duration,
) -> Result<InstallationAccessToken, GitHubError> {
    // Start the monotonic timer no later than the wall-clock sample so any
    // scheduling delay before the request is included in the guard's elapsed
    // time.
    let started_at = Instant::now();
    let acquired_at = SystemTime::now();
    let chrono_buffer = chrono::Duration::from_std(expiry_buffer).map_err(|error| {
        GitHubError::TokenAcquisitionFailed {
            message: format!("invalid token expiry buffer: {error}"),
        }
    })?;

    let secret_result = installation
        .installation_token_with_buffer(chrono_buffer)
        .await;
    let elapsed = started_at.elapsed();
    let secret = match secret_result {
        Ok(secret) => {
            record_token_acquisition_metrics("success", elapsed);
            secret
        }
        Err(error) => {
            record_token_acquisition_metrics("failure", elapsed);
            warn_token_acquisition_failure(installation_id, expiry_buffer, elapsed, &error);
            return Err(classify_token_error(&error));
        }
    };
    let token = secret.expose_secret().to_owned();
    let access_token = InstallationAccessToken::new(token, acquired_at, expiry_buffer)?;
    // Sample the wall clock first, then the monotonic elapsed time, so any
    // scheduling delay between the two samples is included in the guard's
    // conservative estimate rather than omitted from it.
    let wall_now = SystemTime::now();
    let guard_elapsed = started_at.elapsed();
    let now = post_request_now(acquired_at, guard_elapsed, wall_now)?;
    ensure_expiry_outside_buffer(now, access_token.expires_at(), expiry_buffer)?;
    access_token.log_timing(installation_id, expiry_buffer);
    Ok(access_token)
}

/// Computes the effective post-request `now` for the expiry guard.
///
/// `acquired_at` plus monotonic `elapsed` is the request's minimum elapsed
/// wall-clock time: it survives a backwards clock adjustment, which would
/// otherwise inflate the token's remaining lifetime. A fresh wall-clock
/// `wall_now` sample covers the opposite direction, a forward clock adjustment
/// during the request. Taking the later of the two keeps the guard on the
/// conservative side for both directions.
///
/// # Errors
///
/// Returns [`GitHubError::TokenExpired`] when adding `elapsed` to
/// `acquired_at` would overflow the clock.
fn post_request_now(
    acquired_at: SystemTime,
    elapsed: Duration,
    wall_now: SystemTime,
) -> Result<SystemTime, GitHubError> {
    let monotonic_now = acquired_at
        .checked_add(elapsed)
        .ok_or(GitHubError::TokenExpired)?;
    Ok(monotonic_now.max(wall_now))
}

/// Ensures a token's expiry lies strictly beyond `now + expiry_buffer`.
///
/// The rule is strict: an expiry equal to `now + expiry_buffer` is rejected
/// with [`GitHubError::TokenExpired`], as is any expiry before `now` or after
/// it by less than the buffer. Comparing the remaining lifetime against the
/// buffer avoids adding the buffer to `now`, so arbitrarily large buffers
/// cannot overflow the clock and nanosecond precision is preserved.
///
/// # Errors
///
/// Returns [`GitHubError::TokenExpired`] whenever
/// `expires_at <= now + expiry_buffer`.
///
/// # Examples
///
/// ```ignore
/// let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
/// let expires_at = now + Duration::from_secs(300);
/// let result = ensure_expiry_outside_buffer(now, expires_at, Duration::from_secs(300));
/// assert!(matches!(result, Err(GitHubError::TokenExpired)));
/// ```
fn ensure_expiry_outside_buffer(
    now: SystemTime,
    expires_at: SystemTime,
    expiry_buffer: Duration,
) -> Result<(), GitHubError> {
    let remaining = expires_at
        .duration_since(now)
        .map_err(|_| GitHubError::TokenExpired)?;
    if remaining <= expiry_buffer {
        return Err(GitHubError::TokenExpired);
    }
    Ok(())
}

fn record_token_acquisition_metrics(status: &'static str, elapsed: Duration) {
    metrics::counter!(
        "podbot.github.installation_token.acquisitions.total",
        "operation" => "installation_token",
        "status" => status,
    )
    .increment(1);
    metrics::histogram!(
        "podbot.github.installation_token.latency_seconds",
        "operation" => "installation_token",
        "status" => status,
    )
    .record(elapsed.as_secs_f64());
}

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
#[path = "installation_token_tests.rs"]
mod tests;
