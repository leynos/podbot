//! Unit tests for GitHub App installation-token acquisition.
//!
//! These tests own the shared `acquired_at` and `expiry_buffer` fixtures,
//! token metadata construction and debug redaction, and the mock client path
//! through `acquire_installation_token_with_client`.
//!
//! The included `buffer_tests` submodule (`installation_token_buffer_tests.rs`)
//! validates the pure expiry-buffer rule with Proptest properties and
//! deterministic boundary cases. The `clock_tests` submodule
//! (`installation_token_clock_tests.rs`) drives `acquire_with_clock` with a
//! scripted `AcquisitionClock` to cover sampling order, clock adjustments, and
//! request-latency timing. The `outcome_tests` submodule
//! (`installation_token_outcome_tests.rs`) drives `finish_acquisition` for
//! rejection warnings, counters, and metric status semantics.

use std::time::{Duration, SystemTime};

use rstest::{fixture, rstest};

use super::*;
use crate::github::{MockGitHubInstallationTokenClient, acquire_installation_token_with_client};

#[path = "installation_token_buffer_tests.rs"]
mod buffer_tests;
#[path = "installation_token_clock_tests.rs"]
mod clock_tests;
#[path = "installation_token_outcome_tests.rs"]
mod outcome_tests;

const FIXTURE_TOKEN: &str = "ghs_secret_fixture_token";
const INSTALLATION_ID: u64 = 42;

#[fixture]
fn acquired_at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000)
}

#[fixture]
fn expiry_buffer() -> Duration {
    Duration::from_secs(300)
}

#[rstest]
fn token_metadata_uses_one_hour_lifetime(acquired_at: SystemTime, expiry_buffer: Duration) {
    let token =
        InstallationAccessToken::new(String::from(FIXTURE_TOKEN), acquired_at, expiry_buffer)
            .expect("token metadata should be representable");

    assert_eq!(token.token(), FIXTURE_TOKEN);
    assert_eq!(token.acquired_at(), acquired_at);
    assert_eq!(
        token.expires_at(),
        acquired_at + Duration::from_secs(60 * 60)
    );
}

#[rstest]
fn token_metadata_subtracts_refresh_buffer(acquired_at: SystemTime, expiry_buffer: Duration) {
    let token =
        InstallationAccessToken::new(String::from(FIXTURE_TOKEN), acquired_at, expiry_buffer)
            .expect("token metadata should be representable");

    assert_eq!(token.refresh_after(), token.expires_at() - expiry_buffer);
}

/// Extract the failure message from [`InstallationAccessToken::from_metadata`],
/// or describe the unexpected outcome (success, or a different error variant).
fn extract_metadata_rejection(
    acquired_at: SystemTime,
    expires_at: SystemTime,
    expiry_buffer: Duration,
) -> Result<String, String> {
    match InstallationAccessToken::from_metadata(
        String::from(FIXTURE_TOKEN),
        acquired_at,
        expires_at,
        expiry_buffer,
    ) {
        Err(GitHubError::TokenAcquisitionFailed { message }) => Ok(message),
        Ok(_) => Err(String::from("token metadata construction should fail")),
        Err(other) => Err(format!("expected token metadata failure, got: {other:?}")),
    }
}

/// Asserts that [`InstallationAccessToken::from_metadata`] returns a
/// [`GitHubError::TokenAcquisitionFailed`] whose message contains
/// `expected_fragment`.
///
/// A macro rather than a function so the panic is raised inside the calling
/// test, keeping failure line numbers at the call site.
macro_rules! assert_metadata_rejects {
    ($acquired_at:expr, $expires_at:expr, $expiry_buffer:expr, $expected_fragment:expr $(,)?) => {{
        let message = extract_metadata_rejection($acquired_at, $expires_at, $expiry_buffer)
            .expect("metadata construction should fail with TokenAcquisitionFailed");

        assert!(
            message.contains($expected_fragment),
            "expected message to contain {:?}, got: {message}",
            $expected_fragment
        );
    }};
}

#[rstest]
#[case::expiry_before_acquisition(-1_i64, 300_u64, "expiry time precedes acquisition time")]
#[case::refresh_before_acquisition(60_i64, 120_u64, "refresh time precedes acquisition time")]
fn token_metadata_rejects_invalid_ordering(
    acquired_at: SystemTime,
    #[case] expires_offset_secs: i64,
    #[case] expiry_buffer_secs: u64,
    #[case] expected_fragment: &'static str,
) {
    let expires_at = if expires_offset_secs >= 0 {
        acquired_at + Duration::from_secs(expires_offset_secs.unsigned_abs())
    } else {
        acquired_at - Duration::from_secs(expires_offset_secs.unsigned_abs())
    };
    let expiry_buffer = Duration::from_secs(expiry_buffer_secs);
    assert_metadata_rejects!(acquired_at, expires_at, expiry_buffer, expected_fragment);
}

#[rstest]
fn token_debug_redacts_secret(acquired_at: SystemTime, expiry_buffer: Duration) {
    let token =
        InstallationAccessToken::new(String::from(FIXTURE_TOKEN), acquired_at, expiry_buffer)
            .expect("token metadata should be representable");

    let debug_output = format!("{token:?}");

    assert!(
        !debug_output.contains(FIXTURE_TOKEN),
        "debug output must not expose token: {debug_output}"
    );
    assert!(
        debug_output.contains("<redacted>"),
        "debug output should signpost redaction: {debug_output}"
    );
}

#[rstest]
#[tokio::test]
async fn acquire_with_client_returns_token(acquired_at: SystemTime, expiry_buffer: Duration) {
    let token =
        InstallationAccessToken::new(String::from(FIXTURE_TOKEN), acquired_at, expiry_buffer)
            .expect("token metadata should be representable");
    let expected = token.clone();
    let expected_buffer = expiry_buffer;
    let mut mock = MockGitHubInstallationTokenClient::new();
    mock.expect_acquire_installation_token()
        .withf(move |installation_id, buffer| {
            *installation_id == INSTALLATION_ID && *buffer == expected_buffer
        })
        .times(1)
        .return_once(move |_, _| Box::pin(async move { Ok(token) }));

    let result =
        acquire_installation_token_with_client(&mock, INSTALLATION_ID, expiry_buffer).await;

    let acquired_token = result.expect("mocked acquisition should succeed");
    assert_eq!(acquired_token, expected);
}

#[rstest]
#[tokio::test]
async fn acquire_with_client_maps_semantic_failure(expiry_buffer: Duration) {
    let mut mock = MockGitHubInstallationTokenClient::new();
    mock.expect_acquire_installation_token()
        .times(1)
        .returning(|_, _| {
            Box::pin(async {
                Err(GitHubError::TokenAcquisitionFailed {
                    message: String::from("installation suspended"),
                })
            })
        });

    let result =
        acquire_installation_token_with_client(&mock, INSTALLATION_ID, expiry_buffer).await;

    match result {
        Err(GitHubError::TokenAcquisitionFailed { message }) => {
            assert!(message.contains("installation suspended"));
            assert!(
                !message.contains(FIXTURE_TOKEN),
                "error message must not expose token: {message}"
            );
        }
        other => panic!("expected token acquisition failure, got: {other:?}"),
    }
}
