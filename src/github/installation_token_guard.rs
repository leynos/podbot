//! Expiry-buffer guard and clock anchoring for installation-token acquisition.
//!
//! The guard compares a token's remaining lifetime against the configured
//! refresh buffer without adding the buffer to the clock. `acquire_with_clock`
//! anchors the post-request clock to both a pre-request wall-clock sample plus
//! monotonic elapsed time and a fresh post-request wall-clock sample, keeping
//! the rejection decision conservative across wall-clock adjustments.

use std::future::Future;
use std::time::{Duration, Instant, SystemTime};

use secrecy::ExposeSecret;

use crate::error::GitHubError;

use super::{
    InstallationAccessToken, classify_token_error, record_token_acquisition_metrics,
    warn_token_acquisition_failure,
};

/// Wall-clock and monotonic clock samples used to guard token expiry.
pub(super) trait AcquisitionClock {
    /// Opaque monotonic mark used to measure elapsed time.
    type Mark;

    /// Samples the current wall-clock time.
    #[must_use]
    fn wall_now(&self) -> SystemTime;

    /// Starts a monotonic measurement.
    #[must_use]
    fn mark(&self) -> Self::Mark;

    /// Returns the monotonic duration elapsed since `mark`.
    #[must_use]
    fn elapsed_since(&self, mark: &Self::Mark) -> Duration;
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

    fn elapsed_since(&self, mark: &Self::Mark) -> Duration {
        mark.elapsed()
    }
}

/// Acquires a token using the supplied clock and token request future.
///
/// The guard's monotonic timer starts before the wall-clock acquisition
/// sample, and its elapsed time is sampled after the post-request wall-clock
/// sample. Request-latency metrics use their own timer started immediately
/// before the request and are sampled before the secret is converted to an
/// owned `String`.
///
/// # Errors
///
/// Returns [`GitHubError::TokenAcquisitionFailed`] when the expiry buffer or
/// token request fails, and [`GitHubError::TokenExpired`] when the token's
/// expiry falls at or within the configured buffer of the effective
/// post-request clock.
pub(super) async fn acquire_with_clock<C, F, Fut, S>(
    clock: &C,
    installation_id: u64,
    expiry_buffer: Duration,
    request_token: F,
) -> Result<InstallationAccessToken, GitHubError>
where
    C: AcquisitionClock,
    F: FnOnce(chrono::Duration) -> Fut,
    Fut: Future<Output = Result<S, octocrab::Error>>,
    S: ExposeSecret<str>,
{
    let guard_started = clock.mark();
    let acquired_at = clock.wall_now();
    let chrono_buffer = chrono::Duration::from_std(expiry_buffer).map_err(|error| {
        GitHubError::TokenAcquisitionFailed {
            message: format!("invalid token expiry buffer: {error}"),
        }
    })?;

    let request_started = clock.mark();
    let secret_result = request_token(chrono_buffer).await;
    let elapsed = clock.elapsed_since(&request_started);
    let token = match secret_result {
        Ok(secret) => {
            record_token_acquisition_metrics("success", elapsed);
            secret.expose_secret().to_owned()
        }
        Err(error) => {
            record_token_acquisition_metrics("failure", elapsed);
            warn_token_acquisition_failure(installation_id, expiry_buffer, elapsed, &error);
            return Err(classify_token_error(&error));
        }
    };
    let access_token = InstallationAccessToken::new(token, acquired_at, expiry_buffer)?;
    let wall_now = clock.wall_now();
    let guard_elapsed = clock.elapsed_since(&guard_started);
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
pub(super) fn post_request_now(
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
pub(super) fn ensure_expiry_outside_buffer(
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
