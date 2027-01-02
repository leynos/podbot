//! Property-based and boundary tests for the installation-token expiry buffer
//! guard.
//!
//! These tests validate that [`ensure_expiry_outside_buffer`] rejects every
//! token whose expiry is at or within the configured buffer of `now`, with
//! [`GitHubError::TokenExpired`], and accepts expiries strictly beyond it.

use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use rstest::rstest;

use super::super::expiry::{ensure_expiry_outside_buffer, post_request_now};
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

/// Offsets `acquired_at` by a signed whole-second count.
pub(super) fn timestamp_after(acquired_at: SystemTime, offset_secs: i64) -> SystemTime {
    let offset_nanos = i128::from(offset_secs)
        .checked_mul(1_000_000_000)
        .expect("whole-second offset in nanoseconds should fit i128");
    offset_timestamp(acquired_at, offset_nanos)
}

#[rstest]
#[case::monotonic_later_including_pre_acquisition_delay(
    Duration::from_secs(42),
    1_i64,
    Duration::from_secs(10),
    42_i64
)]
#[case::wall_later(Duration::from_secs(1), 60_i64, Duration::ZERO, 60_i64)]
#[case::advanced_wall_later(Duration::from_secs(1), 60_i64, Duration::from_secs(10), 70_i64)]
fn post_request_now_takes_later_sample(
    #[case] guard_elapsed: Duration,
    #[case] wall_offset_secs: i64,
    #[case] wall_elapsed: Duration,
    #[case] expected_offset_secs: i64,
) {
    let acquired_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let wall_now = timestamp_after(acquired_at, wall_offset_secs);
    let now = post_request_now(acquired_at, guard_elapsed, wall_now, wall_elapsed)
        .expect("clock samples should be representable");

    assert_eq!(
        now,
        timestamp_after(acquired_at, expected_offset_secs),
        "the later of the monotonic estimate and advanced wall-clock sample must win",
    );
}

#[rstest]
#[case::backwards_clock_adjustment(
    Duration::from_secs(1),
    -1_i64,
    Duration::ZERO,
    Duration::from_secs(3_600),
)]
#[case::forward_clock_adjustment(
    Duration::from_secs(1),
    3_600_i64,
    Duration::ZERO,
    Duration::from_secs(300)
)]
#[case::delay_and_backwards_clock_between_samples(
    Duration::from_secs(401),
    -499_i64,
    Duration::from_secs(1),
    Duration::from_secs(3_300),
)]
#[case::forward_adjustment_followed_by_delay(
    Duration::from_secs(201),
    3_500_i64,
    Duration::from_secs(200),
    Duration::from_secs(50)
)]
fn rejects_one_hour_token_after_clock_adjustment(
    #[case] guard_elapsed: Duration,
    #[case] wall_offset_secs: i64,
    #[case] wall_elapsed: Duration,
    #[case] buffer: Duration,
) {
    let acquired_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let expires_at = timestamp_after(acquired_at, 3_600);
    let wall_now = timestamp_after(acquired_at, wall_offset_secs);
    let now = post_request_now(acquired_at, guard_elapsed, wall_now, wall_elapsed)
        .expect("clock samples should be representable");
    let result = ensure_expiry_outside_buffer(now, expires_at, buffer);

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        concat!(
            "guard_elapsed={guard_elapsed:?}, wall_offset_secs={wall_offset_secs}, ",
            "wall_elapsed={wall_elapsed:?}, buffer={buffer:?} must reject: {result:?}",
        ),
        guard_elapsed = guard_elapsed,
        wall_offset_secs = wall_offset_secs,
        wall_elapsed = wall_elapsed,
        buffer = buffer,
        result = result,
    );
}

#[rstest]
fn post_request_now_rejects_elapsed_overflow(acquired_at: SystemTime) {
    let guard_overflow = post_request_now(acquired_at, Duration::MAX, acquired_at, Duration::ZERO);
    assert!(
        matches!(guard_overflow, Err(GitHubError::TokenExpired)),
        "guard elapsed overflow must reject the token: {guard_overflow:?}",
    );

    let wall_overflow = post_request_now(acquired_at, Duration::ZERO, acquired_at, Duration::MAX);
    assert!(
        matches!(wall_overflow, Err(GitHubError::TokenExpired)),
        "wall elapsed overflow must reject the token: {wall_overflow:?}",
    );
}
