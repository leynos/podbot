//! Installation-token request orchestration and clock sampling.
//!
//! This module owns the decision about which clock samples to take around a
//! token request and how to combine them into an explicit
//! [`AcquisitionOutcome`]. Observability and error classification belong to
//! the sibling observability module; this unit only orchestrates the clock,
//! request future, token metadata, and expiry decision.

use std::future::Future;
use std::time::{Duration, Instant, SystemTime};

use secrecy::ExposeSecret;

use crate::error::GitHubError;

use super::InstallationAccessToken;
use super::expiry::{ExpiryRejection, ensure_expiry_outside_buffer, post_request_now};

/// Wall-clock and monotonic clock samples used to guard token expiry.
pub(super) trait AcquisitionClock {
    /// Opaque monotonic mark used to measure elapsed time.
    type Mark;

    /// Samples the current wall-clock time.
    #[must_use]
    fn wall_now(&self) -> SystemTime;

    /// Takes a monotonic mark.
    #[must_use]
    fn mark(&self) -> Self::Mark;

    /// Returns the monotonic duration elapsed between `earlier` and `later`.
    ///
    /// # Examples
    ///
    /// ```ignore
    /// let clock = SystemClock;
    /// let started = clock.mark();
    /// let finished = clock.mark();
    /// let elapsed = clock.elapsed_between(&started, &finished);
    /// assert!(elapsed <= Duration::from_secs(1));
    /// ```
    #[must_use]
    fn elapsed_between(&self, earlier: &Self::Mark, later: &Self::Mark) -> Duration;
}

/// Production clock backed by [`SystemTime::now`] and [`Instant::now`].
pub(super) struct SystemClock;

impl AcquisitionClock for SystemClock {
    type Mark = Instant;

    fn wall_now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn mark(&self) -> Self::Mark {
        Instant::now()
    }

    fn elapsed_between(&self, earlier: &Self::Mark, later: &Self::Mark) -> Duration {
        later.saturating_duration_since(*earlier)
    }
}

/// Explicit outcome of an acquisition attempt before observability reporting.
///
/// Each variant records whether the Octocrab request was attempted and
/// succeeded or failed, so the observability boundary can record the matching
/// metric status and classify or log the error without making decisions for
/// the orchestration unit.
#[derive(Debug)]
pub(super) enum AcquisitionOutcome {
    /// The token was acquired and passed the expiry guard.
    Acquired {
        /// The validated token.
        token: InstallationAccessToken,
        /// Elapsed time of the Octocrab token request.
        request_elapsed: Duration,
    },
    /// The Octocrab token request failed.
    RequestFailed {
        /// Original Octocrab error, kept for classification and diagnostics.
        error: Box<octocrab::Error>,
        /// Elapsed time of the Octocrab token request.
        request_elapsed: Duration,
    },
    /// The token request succeeded but timing metadata could not be built.
    MetadataFailed {
        /// GitHub error from metadata construction.
        error: GitHubError,
        /// Elapsed time of the successful Octocrab token request.
        request_elapsed: Duration,
    },
    /// The acquired token was rejected by the expiry guard.
    Expired {
        /// Non-secret clock samples that led to the rejection.
        rejection: ExpiryRejection,
        /// Elapsed time of the successful Octocrab token request.
        request_elapsed: Duration,
    },
    /// The configured expiry buffer could not be represented by Chrono.
    InvalidBuffer {
        /// GitHub error describing the invalid buffer.
        error: GitHubError,
    },
}

/// Acquires a token using the supplied clock and token request future.
///
/// The guard's monotonic timer starts before the wall-clock acquisition
/// sample. Request-latency timing uses its own timer started immediately
/// before the request and is sampled before the secret is converted into an
/// owned string. After the request, a monotonic mark is taken before the
/// post-request wall-clock sample, and one final monotonic mark is taken after
/// that sample. Both the time since the guard start and the time since the wall
/// mark are measured to that final mark, so a pause between the two elapsed
/// reads cannot leave the wall estimate stale. The later of the advanced wall
/// sample and the pre-request monotonic estimate is used for the expiry
/// decision. The result is a final sampled time: a pause after the final
/// monotonic sample remains possible.
///
/// # Examples
///
/// ```ignore
/// let outcome = acquire_with_clock(
///     &SystemClock,
///     Duration::from_secs(300),
///     |chrono_buffer| async move {
///         octocrab
///             .installation_token_with_buffer(chrono_buffer)
///             .await
///     },
/// )
/// .await;
///
/// assert!(matches!(outcome, AcquisitionOutcome::Acquired { .. }));
/// ```
pub(super) async fn acquire_with_clock<C, F, Fut, S>(
    clock: &C,
    expiry_buffer: Duration,
    request_token: F,
) -> AcquisitionOutcome
where
    C: AcquisitionClock,
    F: FnOnce(chrono::Duration) -> Fut,
    Fut: Future<Output = Result<S, octocrab::Error>>,
    S: ExposeSecret<str>,
{
    let guard_started = clock.mark();
    let acquired_at = clock.wall_now();
    let chrono_buffer = match chrono_expiry_buffer(expiry_buffer) {
        Ok(buffer) => buffer,
        Err(error) => return AcquisitionOutcome::InvalidBuffer { error },
    };

    let request_started = clock.mark();
    let secret_result = request_token(chrono_buffer).await;
    let request_finished = clock.mark();
    let request_elapsed = clock.elapsed_between(&request_started, &request_finished);
    let token = match secret_result {
        Ok(secret) => secret.expose_secret().to_owned(),
        Err(error) => {
            return AcquisitionOutcome::RequestFailed {
                error: Box::new(error),
                request_elapsed,
            };
        }
    };
    let access_token = match InstallationAccessToken::new(token, acquired_at, expiry_buffer) {
        Ok(validated) => validated,
        Err(error) => {
            return AcquisitionOutcome::MetadataFailed {
                error,
                request_elapsed,
            };
        }
    };

    let samples = sample_post_request(clock, &guard_started);
    let expires_at = access_token.expires_at();
    if let Some(rejection) = expiry_rejection(acquired_at, expires_at, expiry_buffer, samples) {
        return AcquisitionOutcome::Expired {
            rejection,
            request_elapsed,
        };
    }
    AcquisitionOutcome::Acquired {
        token: access_token,
        request_elapsed,
    }
}

/// Post-request monotonic and wall-clock samples used by the expiry decision.
#[derive(Clone, Copy)]
struct PostRequestSamples {
    guard_elapsed: Duration,
    wall_now: SystemTime,
    wall_elapsed: Duration,
}

fn chrono_expiry_buffer(expiry_buffer: Duration) -> Result<chrono::Duration, GitHubError> {
    chrono::Duration::from_std(expiry_buffer).map_err(|error| GitHubError::TokenAcquisitionFailed {
        message: format!("invalid token expiry buffer: {error}"),
    })
}

fn sample_post_request<C: AcquisitionClock>(
    clock: &C,
    guard_started: &C::Mark,
) -> PostRequestSamples {
    let wall_mark = clock.mark();
    let wall_now = clock.wall_now();
    let decision_mark = clock.mark();
    let guard_elapsed = clock.elapsed_between(guard_started, &decision_mark);
    let wall_elapsed = clock.elapsed_between(&wall_mark, &decision_mark);
    PostRequestSamples {
        guard_elapsed,
        wall_now,
        wall_elapsed,
    }
}

fn expiry_rejection(
    acquired_at: SystemTime,
    expires_at: SystemTime,
    expiry_buffer: Duration,
    samples: PostRequestSamples,
) -> Option<ExpiryRejection> {
    post_request_now(
        acquired_at,
        samples.guard_elapsed,
        samples.wall_now,
        samples.wall_elapsed,
    )
    .map_or(
        Some(ExpiryRejection {
            acquired_at,
            expires_at,
            now: None,
        }),
        |now| {
            ensure_expiry_outside_buffer(now, expires_at, expiry_buffer)
                .err()
                .map(|_| ExpiryRejection {
                    acquired_at,
                    expires_at,
                    now: Some(now),
                })
        },
    )
}
