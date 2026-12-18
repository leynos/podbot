//! Unit tests for installation-token observability helpers.

use std::time::Duration;

use rstest::rstest;
use snafu::GenerateImplicitData;

use super::{
    TokenRequestStatus, classify_token_error, is_timeout_error, record_token_acquisition_metrics,
    warn_token_acquisition_failure,
};
use crate::github::test_support::{CounterEvent, RecordingMetrics};

const INSTALLATION_ID: u64 = 42;

#[rstest]
fn token_error_mapping_preserves_transport_failure_context() {
    let io_error = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused");
    let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(io_error);
    let error = octocrab::Error::Service {
        source: boxed,
        backtrace: snafu::Backtrace::generate(),
    };

    let raw = error.to_string();
    let classified = classify_token_error(&error);

    match classified {
        crate::error::GitHubError::TokenAcquisitionFailed { message } => {
            assert!(
                message.contains(&raw),
                "complete transport error display must survive token classification: {message}"
            );
            assert_eq!(
                error.to_string(),
                raw,
                "token classification must leave the original error context intact"
            );
            assert!(
                message.contains("connectivity") || message.contains("network"),
                "expected transport remediation context in: {message}"
            );
            assert!(
                !message.contains("GitHub rejected installation token acquisition"),
                "transport failures must not be reported as GitHub rejections: {message}"
            );
        }
        other => panic!("expected token acquisition failure, got: {other:?}"),
    }
}

#[rstest]
#[case::timed_out(std::io::ErrorKind::TimedOut, true)]
#[case::connection_refused(std::io::ErrorKind::ConnectionRefused, false)]
fn token_error_timeout_detection_checks_service_io_errors(
    #[case] error_kind: std::io::ErrorKind,
    #[case] expected_timeout: bool,
) {
    let io_error = std::io::Error::new(error_kind, "transport failure");
    let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(io_error);
    let error = octocrab::Error::Service {
        source: boxed,
        backtrace: snafu::Backtrace::generate(),
    };

    assert_eq!(is_timeout_error(&error), expected_timeout);
}

#[rstest]
#[case::success(TokenRequestStatus::Success, "success")]
#[case::failure(TokenRequestStatus::Failure, "failure")]
fn record_token_acquisition_metrics_emits_counter_and_histogram(
    #[case] status: TokenRequestStatus,
    #[case] expected_label: &'static str,
) {
    let recorder = RecordingMetrics::default();
    metrics::with_local_recorder(&recorder, || {
        record_token_acquisition_metrics(status, Duration::from_millis(42));
    });

    assert_eq!(
        recorder.events(),
        vec![CounterEvent {
            name: "podbot.github.installation_token.acquisitions.total".to_owned(),
            labels: vec![
                ("operation".to_owned(), "installation_token".to_owned()),
                ("status".to_owned(), expected_label.to_owned()),
            ],
            value: 1,
        }],
        "acquisitions counter should be incremented once for status={expected_label}"
    );

    let histogram_events = recorder.histogram_events();
    assert_eq!(
        histogram_events.len(),
        1,
        "exactly one latency histogram observation expected for status={expected_label}"
    );
    let hist = histogram_events
        .first()
        .expect("histogram event count checked above");
    assert_eq!(
        hist.name,
        "podbot.github.installation_token.latency_seconds"
    );
    assert!(
        hist.labels
            .contains(&("operation".to_owned(), "installation_token".to_owned())),
        "latency histogram should have operation label: {hist:?}"
    );
    assert!(
        hist.labels
            .contains(&("status".to_owned(), expected_label.to_owned())),
        "latency histogram should have status={expected_label} label: {hist:?}"
    );
    assert!(
        hist.value >= 0.0,
        "latency histogram value should be non-negative: {}",
        hist.value
    );
}

#[rstest]
#[case::timed_out(std::io::ErrorKind::TimedOut, 5_000, true)]
#[case::connection_refused(std::io::ErrorKind::ConnectionRefused, 100, false)]
fn warn_token_acquisition_failure_timeout_counter_matches_error_kind(
    #[case] error_kind: std::io::ErrorKind,
    #[case] elapsed_millis: u64,
    #[case] expect_timeout_counter: bool,
) {
    let recorder = RecordingMetrics::default();
    let io_error = std::io::Error::new(error_kind, "transport failure");
    let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(io_error);
    let error = octocrab::Error::Service {
        source: boxed,
        backtrace: snafu::Backtrace::generate(),
    };

    metrics::with_local_recorder(&recorder, || {
        warn_token_acquisition_failure(
            INSTALLATION_ID,
            Duration::from_secs(300),
            Duration::from_millis(elapsed_millis),
            &error,
        );
    });

    let events = recorder.events();
    let timeout_counter = events
        .iter()
        .find(|e| e.name == "podbot.github.installation_token.timeout_failures.total");

    if expect_timeout_counter {
        assert!(
            timeout_counter.is_some(),
            "expected timeout counter for {error_kind:?}: {events:?}"
        );
        let recorded_counter = timeout_counter.expect("timeout counter checked above");
        assert_eq!(
            recorded_counter.value, 1,
            "timeout counter should be incremented once"
        );
    } else {
        assert!(
            timeout_counter.is_none(),
            "timeout counter must not be emitted for {error_kind:?}: {events:?}"
        );
    }
}
