//! Property-based and boundary tests for the installation-token expiry buffer
//! guard.
//!
//! These tests validate that [`ensure_expiry_outside_buffer`] rejects every
//! token whose expiry is at or within the configured buffer of `now`, with
//! [`GitHubError::TokenExpired`], and accepts expiries strictly beyond it.

use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use rstest::rstest;

use super::super::*;
use super::{FIXTURE_TOKEN, acquired_at, expiry_buffer};

/// Last representable `now` second: 2100-01-01T00:00:00Z.
const MAX_NOW_SECONDS: u64 = 4_102_444_800;
/// Maximum generated buffer or offset: one common year in seconds.
const MAX_BUFFER_SECONDS: u64 = 31_536_000;

/// Generates whole-second and nanosecond durations from zero through one year.
fn duration_strategy() -> impl Strategy<Value = Duration> {
    (0_u64..=MAX_BUFFER_SECONDS, 0_u32..1_000_000_000)
        .prop_map(|(seconds, nanos)| Duration::new(seconds, nanos))
}

/// Generates `now` values from the Unix epoch through the year 2100.
fn now_strategy() -> impl Strategy<Value = SystemTime> {
    (0_u64..=MAX_NOW_SECONDS, 0_u32..1_000_000_000).prop_map(|(seconds, nanos)| {
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::new(seconds, nanos))
            .expect("timestamps up to 2100 should be representable")
    })
}

proptest! {
    #[test]
    fn rejects_expiry_within_buffer(
        now in now_strategy(),
        buffer in duration_strategy(),
        offset in duration_strategy(),
    ) {
        let delta = offset.min(buffer);
        let expires_at = now
            .checked_add(buffer)
            .expect("now plus a one-year buffer should be representable")
            .checked_sub(delta)
            .expect("expiry at or after now should be representable");
        let result = ensure_expiry_outside_buffer(now, expires_at, buffer);
        prop_assert!(
            matches!(result, Err(GitHubError::TokenExpired)),
            "expected TokenExpired for now={now:?}, expires_at={expires_at:?}, \
             buffer={buffer:?}, delta={delta:?}, got: {result:?}",
        );
    }

    #[test]
    fn rejects_expiry_before_now(
        expires_at in now_strategy(),
        offset in duration_strategy(),
        buffer in duration_strategy(),
    ) {
        let delta = offset + Duration::from_nanos(1);
        let now = expires_at
            .checked_add(delta)
            .expect("now after expiry should be representable");
        let result = ensure_expiry_outside_buffer(now, expires_at, buffer);
        prop_assert!(
            matches!(result, Err(GitHubError::TokenExpired)),
            "expected TokenExpired for expires_at={expires_at:?}, \
             now={now:?}, buffer={buffer:?}, delta={delta:?}, got: {result:?}",
        );
    }

    #[test]
    fn rejects_expiry_at_exact_boundary(
        now in now_strategy(),
        buffer in duration_strategy(),
    ) {
        let expires_at = now
            .checked_add(buffer)
            .expect("now plus a one-year buffer should be representable");
        let result = ensure_expiry_outside_buffer(now, expires_at, buffer);
        prop_assert!(
            matches!(result, Err(GitHubError::TokenExpired)),
            "expected TokenExpired at the exact boundary for now={now:?}, \
             expires_at={expires_at:?}, buffer={buffer:?}, got: {result:?}",
        );
    }

    #[test]
    fn accepts_expiry_beyond_buffer(
        now in now_strategy(),
        buffer in duration_strategy(),
        offset in duration_strategy(),
    ) {
        let delta = offset + Duration::from_nanos(1);
        let expires_at = now
            .checked_add(buffer)
            .expect("now plus a one-year buffer should be representable")
            .checked_add(delta)
            .expect("expiry beyond the buffer should be representable");
        let result = ensure_expiry_outside_buffer(now, expires_at, buffer);
        prop_assert!(
            result.is_ok(),
            "expected Ok(()) for now={now:?}, expires_at={expires_at:?}, \
             buffer={buffer:?}, delta={delta:?}, got: {result:?}",
        );
    }
}

/// Offsets `now` by a signed nanosecond count without overflowing.
fn offset_timestamp(now: SystemTime, offset_nanos: i128) -> SystemTime {
    if offset_nanos >= 0 {
        let magnitude = u64::try_from(offset_nanos).expect("positive offset fits u64");
        now.checked_add(Duration::from_nanos(magnitude))
            .expect("expiry timestamp should be representable")
    } else {
        let magnitude =
            u64::try_from(offset_nanos.unsigned_abs()).expect("negative offset magnitude fits u64");
        now.checked_sub(Duration::from_nanos(magnitude))
            .expect("expiry timestamp should be representable")
    }
}

#[rstest]
#[case::exact_boundary(Duration::from_secs(300), 300_000_000_000_i128, true)]
#[case::one_nanosecond_beyond(Duration::from_secs(300), 300_000_000_001_i128, false)]
#[case::one_nanosecond_within(Duration::from_secs(300), 299_999_999_999_i128, true)]
#[case::one_hour_buffer_boundary(Duration::from_secs(3_600), 3_600_000_000_000_i128, true)]
#[case::zero_buffer_at_now(Duration::ZERO, 0_i128, true)]
#[case::zero_buffer_after_now(Duration::ZERO, 1_i128, false)]
#[case::max_buffer_rejects(Duration::MAX, 300_000_000_000_i128, true)]
fn ensure_expiry_outside_buffer_cases(
    acquired_at: SystemTime,
    #[case] buffer: Duration,
    #[case] offset_nanos: i128,
    #[case] expect_rejected: bool,
) {
    let expires_at = offset_timestamp(acquired_at, offset_nanos);
    let result = ensure_expiry_outside_buffer(acquired_at, expires_at, buffer);

    if expect_rejected {
        assert!(
            matches!(result, Err(GitHubError::TokenExpired)),
            "expected TokenExpired for expires_at={expires_at:?}, \
             now={acquired_at:?}, buffer={buffer:?}, got: {result:?}",
        );
    } else {
        assert!(
            result.is_ok(),
            "expected Ok(()) for expires_at={expires_at:?}, \
             now={acquired_at:?}, buffer={buffer:?}, got: {result:?}",
        );
    }
}

#[rstest]
fn rejects_exact_fixture_boundary(acquired_at: SystemTime, expiry_buffer: Duration) {
    let expires_at = acquired_at
        .checked_add(expiry_buffer)
        .expect("acquired_at plus buffer should be representable");
    let result = ensure_expiry_outside_buffer(acquired_at, expires_at, expiry_buffer);

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "expected TokenExpired when expires_at equals now + buffer, got: {result:?}",
    );
}

#[rstest]
fn rejects_one_hour_buffer_and_new_rejects_larger(acquired_at: SystemTime) {
    let one_hour = Duration::from_secs(60 * 60);
    let token = InstallationAccessToken::new(String::from(FIXTURE_TOKEN), acquired_at, one_hour)
        .expect("a one-hour buffer leaves refresh_after at acquisition time");
    let result = ensure_expiry_outside_buffer(acquired_at, token.expires_at(), one_hour);
    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "a one-hour buffer must be rejected because the lifetime equals the buffer, got: {result:?}",
    );

    let oversized = InstallationAccessToken::new(
        String::from(FIXTURE_TOKEN),
        acquired_at,
        one_hour + Duration::from_secs(1),
    );
    assert!(
        matches!(oversized, Err(GitHubError::TokenAcquisitionFailed { .. })),
        "buffers above the one-hour lifetime must fail metadata construction: {oversized:?}",
    );
}

#[rstest]
fn post_request_now_tracks_monotonic_elapsed(acquired_at: SystemTime) {
    let elapsed = Duration::from_secs(42);
    let wall_now = acquired_at
        .checked_add(Duration::from_secs(1))
        .expect("one second after acquisition should be representable");
    let now = post_request_now(acquired_at, elapsed, wall_now)
        .expect("acquiring a timestamp 42 seconds later should be representable");
    let expected = acquired_at
        .checked_add(elapsed)
        .expect("expected timestamp should be representable");

    assert_eq!(
        now, expected,
        "post-request clock must advance by the monotonic elapsed time",
    );
}

#[rstest]
fn one_hour_buffer_rejects_after_backwards_clock_adjustment(acquired_at: SystemTime) {
    let one_hour = Duration::from_secs(3_600);
    let expires_at = acquired_at
        .checked_add(one_hour)
        .expect("one-hour expiry should be representable");
    let wall_now = acquired_at
        .checked_sub(Duration::from_secs(1))
        .expect("one second before acquisition should be representable");
    // The monotonic estimate keeps `now` at or after `acquired_at` even
    // though the fresh wall-clock sample moved backwards during the request.
    let now = post_request_now(acquired_at, Duration::from_secs(1), wall_now)
        .expect("one-second request should be representable");
    let result = ensure_expiry_outside_buffer(now, expires_at, one_hour);

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "a one-hour buffer must reject a one-hour token despite a backwards clock adjustment, \
         got: {result:?}",
    );
}

#[rstest]
fn one_hour_buffer_rejects_after_forward_clock_adjustment(acquired_at: SystemTime) {
    let one_hour = Duration::from_secs(3_600);
    let expires_at = acquired_at
        .checked_add(one_hour)
        .expect("one-hour expiry should be representable");
    let wall_now = acquired_at
        .checked_add(one_hour)
        .expect("one-hour clock jump should be representable");
    // A forward wall-clock jump makes the token look older than the monotonic
    // estimate; the later wall-clock sample must be used by the guard.
    let now = post_request_now(acquired_at, Duration::from_secs(1), wall_now)
        .expect("one-second request should be representable");
    let result = ensure_expiry_outside_buffer(now, expires_at, Duration::from_secs(300));

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "a forward clock adjustment must reject a token the wall clock already expired, \
         got: {result:?}",
    );
}

#[rstest]
fn post_request_now_includes_pre_acquisition_delay(acquired_at: SystemTime) {
    // The monotonic timer starts no later than `acquired_at`, so elapsed time
    // may exceed the fresh wall-clock difference and must remain conservative.
    let elapsed = Duration::from_secs(5);
    let wall_now = acquired_at
        .checked_add(Duration::from_secs(1))
        .expect("one second after acquisition should be representable");
    let now = post_request_now(acquired_at, elapsed, wall_now)
        .expect("five-second elapsed time should be representable");
    let expected = acquired_at
        .checked_add(elapsed)
        .expect("five seconds after acquisition should be representable");

    assert_eq!(
        now, expected,
        "elapsed time measured from before acquisition must be preserved",
    );
}
