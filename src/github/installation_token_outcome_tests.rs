//! Outcome and observability tests for installation-token acquisition.
//!
//! These tests drive `acquire_with_clock` with a scripted clock and report
//! results through `finish_acquisition`, validating the metrics and warnings
//! emitted for expiry rejection and the other acquisition outcomes.

use std::io;
use std::time::{Duration, SystemTime};

use rstest::rstest;
use secrecy::SecretString;
use snafu::GenerateImplicitData;

use super::super::acquisition::{AcquisitionOutcome, acquire_with_clock};
use super::super::observability::finish_acquisition;
use super::clock_tests::{FakeClock, current_thread_runtime, run_scripted_acquisition};
use super::{INSTALLATION_ID, acquired_at};
use crate::error::GitHubError;
use crate::github::test_support::{CounterEvent, RecordingMetrics};

const ACQUISITIONS_COUNTER: &str = "podbot.github.installation_token.acquisitions.total";
const EXPIRY_REJECTIONS_COUNTER: &str = "podbot.github.installation_token.expiry_rejections.total";
const LATENCY_HISTOGRAM: &str = "podbot.github.installation_token.latency_seconds";

fn has_label(event: &CounterEvent, key: &str, value: &str) -> bool {
    event.labels.contains(&(key.to_owned(), value.to_owned()))
}

fn assert_acquisition_status(recorder: &RecordingMetrics, expected_status: &str) {
    let counters = recorder.events();
    let mut acquisitions = counters
        .iter()
        .filter(|event| event.name == ACQUISITIONS_COUNTER);
    let acquisition = acquisitions
        .next()
        .expect("acquisition counter should be recorded");
    assert!(
        acquisitions.next().is_none(),
        "exactly one acquisition counter should be recorded: {counters:?}",
    );
    assert_eq!(acquisition.value, 1);
    assert!(has_label(acquisition, "operation", "installation_token"));
    assert!(
        has_label(acquisition, "status", expected_status),
        "acquisition counter must report status={expected_status}: {acquisition:?}",
    );

    let histograms = recorder.histogram_events();
    let mut latency_events = histograms
        .iter()
        .filter(|event| event.name == LATENCY_HISTOGRAM);
    let latency = latency_events
        .next()
        .expect("latency histogram should be recorded");
    assert!(
        latency_events.next().is_none(),
        "exactly one latency histogram should be recorded: {histograms:?}",
    );
    assert!(
        latency
            .labels
            .contains(&("operation".to_owned(), "installation_token".to_owned())),
        "latency histogram should carry operation label: {latency:?}",
    );
    assert!(
        latency
            .labels
            .contains(&("status".to_owned(), expected_status.to_owned())),
        "latency histogram must report status={expected_status}: {latency:?}",
    );
}

fn assert_no_failure_acquisition_counter(recorder: &RecordingMetrics) {
    let events = recorder.events();
    assert!(
        !events.iter().any(
            |event| event.name == ACQUISITIONS_COUNTER && has_label(event, "status", "failure")
        ),
        "expiry rejection must not record a failure acquisition status: {events:?}",
    );
}

fn service_error() -> octocrab::Error {
    octocrab::Error::Service {
        source: Box::new(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "token endpoint unavailable",
        )),
        backtrace: snafu::Backtrace::generate(),
    }
}

#[test]
#[tracing_test::traced_test]
fn expiry_rejection_emits_warning_and_counter() {
    let acquired_at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let clock = FakeClock::new(
        [acquired_at, acquired_at],
        [
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(0),
        ],
    );
    let buffer = Duration::from_secs(3_600);
    let outcome = run_scripted_acquisition(&clock, buffer);
    assert!(
        matches!(&outcome, AcquisitionOutcome::Expired { .. }),
        "a buffer equal to the token lifetime must reject: {outcome:?}",
    );

    let recorder = RecordingMetrics::default();
    let result = metrics::with_local_recorder(&recorder, || {
        finish_acquisition(outcome, INSTALLATION_ID, buffer)
    });
    assert!(matches!(result, Err(GitHubError::TokenExpired)));

    assert_acquisition_status(&recorder, "success");
    assert_no_failure_acquisition_counter(&recorder);

    let events = recorder.events();
    let rejection = events
        .iter()
        .find(|event| event.name == EXPIRY_REJECTIONS_COUNTER)
        .expect("expiry rejection counter should be recorded");
    assert_eq!(rejection.value, 1);
    assert_eq!(
        rejection.labels,
        vec![("operation".to_owned(), "installation_token".to_owned())],
        "expiry rejection counter should carry only the operation label",
    );

    assert!(logs_contain(
        "rejected GitHub App installation token because it expires within the configured buffer"
    ));
    assert!(logs_contain("error_category="));
    assert!(logs_contain("token_expired"));
    assert!(logs_contain("installation_id=42"));
    assert!(logs_contain("expiry_buffer_seconds=3600"));
    assert!(logs_contain("acquired_at="));
    assert!(logs_contain("expires_at="));
    assert!(logs_contain("now="));
}

#[rstest]
fn request_failure_records_failure_status(acquired_at: SystemTime) {
    let clock = FakeClock::new(
        [acquired_at],
        [Duration::ZERO, Duration::ZERO, Duration::from_secs(1)],
    );
    let buffer = Duration::from_secs(300);
    let outcome = current_thread_runtime().block_on(acquire_with_clock(
        &clock,
        buffer,
        |_chrono_buffer| async { Err::<SecretString, octocrab::Error>(service_error()) },
    ));
    assert!(
        matches!(&outcome, AcquisitionOutcome::RequestFailed { .. }),
        "a failed request must produce RequestFailed: {outcome:?}",
    );

    let recorder = RecordingMetrics::default();
    let result = metrics::with_local_recorder(&recorder, || {
        finish_acquisition(outcome, INSTALLATION_ID, buffer)
    });
    assert!(matches!(
        result,
        Err(GitHubError::TokenAcquisitionFailed { .. })
    ));
    assert_acquisition_status(&recorder, "failure");
    assert!(
        !recorder.events().iter().any(
            |event| event.name == ACQUISITIONS_COUNTER && has_label(event, "status", "success")
        ),
        "request failure must not record a success acquisition status",
    );
}

#[rstest]
fn metadata_failure_records_request_success_status(acquired_at: SystemTime) {
    let clock = FakeClock::new(
        [acquired_at],
        [Duration::ZERO, Duration::ZERO, Duration::from_secs(1)],
    );
    let buffer = Duration::from_secs(3_601);
    let outcome = run_scripted_acquisition(&clock, buffer);
    assert!(
        matches!(&outcome, AcquisitionOutcome::MetadataFailed { .. }),
        "a buffer above the token lifetime must fail metadata construction: {outcome:?}",
    );

    let recorder = RecordingMetrics::default();
    let result = metrics::with_local_recorder(&recorder, || {
        finish_acquisition(outcome, INSTALLATION_ID, buffer)
    });
    match result {
        Err(GitHubError::TokenAcquisitionFailed { message }) => assert!(
            message.contains("refresh time precedes acquisition time"),
            "metadata failure should explain the invalid refresh time: {message}",
        ),
        other => panic!("expected metadata failure, got: {other:?}"),
    }
    assert_acquisition_status(&recorder, "success");
    assert_no_failure_acquisition_counter(&recorder);
    assert!(
        !recorder
            .events()
            .iter()
            .any(|event| event.name == EXPIRY_REJECTIONS_COUNTER),
        "metadata failure must not record an expiry rejection",
    );
}

#[rstest]
fn invalid_buffer_records_no_request_metrics(acquired_at: SystemTime) {
    let clock = FakeClock::new([acquired_at], [Duration::ZERO]);
    let outcome = run_scripted_acquisition(&clock, Duration::MAX);
    assert!(
        matches!(&outcome, AcquisitionOutcome::InvalidBuffer { .. }),
        "an unrepresentable buffer must not trigger a request: {outcome:?}",
    );

    let recorder = RecordingMetrics::default();
    let result = metrics::with_local_recorder(&recorder, || {
        finish_acquisition(outcome, INSTALLATION_ID, Duration::MAX)
    });
    match result {
        Err(GitHubError::TokenAcquisitionFailed { message }) => assert!(
            message.contains("invalid token expiry buffer"),
            "invalid buffer errors should identify the buffer: {message}",
        ),
        other => panic!("expected invalid buffer failure, got: {other:?}"),
    }
    assert_eq!(
        recorder.events(),
        Vec::new(),
        "invalid buffer must not record a request counter",
    );
    assert_eq!(
        recorder.histogram_events(),
        Vec::new(),
        "invalid buffer must not record a request histogram",
    );
}
