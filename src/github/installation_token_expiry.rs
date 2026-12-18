//! Pure expiry-buffer decisions and post-request clock anchoring.
//!
//! The expiry module owns the token-expiry rule and the calculation that
//! anchors the post-request time to monotonic and wall-clock samples. It has no
//! metrics, logging, or error-classification side effects so tests can exercise
//! the decision independently of the acquisition adapter.

use std::time::{Duration, SystemTime};

use crate::error::GitHubError;

/// Non-secret clock samples recorded when the expiry guard rejects a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ExpiryRejection {
    /// Pre-request wall-clock sample used to derive the token metadata.
    pub(super) acquired_at: SystemTime,
    /// Token expiry derived from `acquired_at`.
    pub(super) expires_at: SystemTime,
    /// Effective post-request time, or `None` when its arithmetic overflowed.
    pub(super) now: Option<SystemTime>,
}

/// Computes the effective post-request `now` for the expiry guard.
///
/// `acquired_at` plus monotonic `elapsed` is the request's minimum elapsed
/// wall-clock time: it survives a backwards clock adjustment, which would
/// otherwise inflate the token's remaining lifetime. A fresh wall-clock
/// `wall_now` sample covers the opposite direction, a forward clock adjustment
/// during the request, while `wall_elapsed` advances that sample from a
/// monotonic mark taken before the wall-clock read to the same final monotonic
/// mark as `guard_elapsed`. Callers must derive both elapsed durations from one
/// final monotonic mark so a pause between reads cannot leave the wall estimate
/// stale. Taking the later of the monotonic estimate and the advanced
/// wall-clock sample keeps the guard on the conservative side for both
/// directions and across a delay before the final sample. The result is a final
/// sampled time; a pause after that sample remains possible.
///
/// # Errors
///
/// Returns [`GitHubError::TokenExpired`] when adding elapsed time to either
/// clock sample would overflow the clock.
///
/// # Examples
///
/// ```ignore
/// let acquired_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
/// let wall_now = acquired_at + Duration::from_secs(4_500);
/// let now = post_request_now(
///     acquired_at,
///     Duration::from_secs(201),
///     wall_now,
///     Duration::from_secs(200),
/// )?;
///
/// assert_eq!(now, wall_now + Duration::from_secs(200));
/// ```
pub(super) fn post_request_now(
    acquired_at: SystemTime,
    guard_elapsed: Duration,
    wall_now: SystemTime,
    wall_elapsed: Duration,
) -> Result<SystemTime, GitHubError> {
    let monotonic_now = acquired_at
        .checked_add(guard_elapsed)
        .ok_or(GitHubError::TokenExpired)?;
    let advanced_wall_now = wall_now
        .checked_add(wall_elapsed)
        .ok_or(GitHubError::TokenExpired)?;
    Ok(monotonic_now.max(advanced_wall_now))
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
