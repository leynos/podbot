//! Adapter-level clock sampling tests for installation-token acquisition.
//!
//! These tests exercise [`acquire_with_clock`] with a scripted clock so the
//! guard and request-latency timer sampling order, delay handling, and
//! wall-clock adjustment behaviour are validated through the adapter path.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use rstest::rstest;
use secrecy::{ExposeSecret, SecretString};

use super::super::installation_token_guard::{AcquisitionClock, acquire_with_clock};
use super::super::*;
use super::buffer_tests::timestamp_after;
use super::{FIXTURE_TOKEN, INSTALLATION_ID, acquired_at, expiry_buffer};
use crate::github::test_support::RecordingMetrics;

/// Opaque monotonic mark issued by [`FakeClock`].
#[derive(Clone, Copy)]
struct FakeMark(u64);

/// Ordered clock operation recorded by [`FakeClock`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum ClockEvent {
    Mark,
    WallNow,
    Elapsed,
    ExposeSecret,
}

/// Scripted clock state for adapter sampling-order tests.
struct FakeClockState {
    wall_samples: VecDeque<SystemTime>,
    elapsed_by_mark: VecDeque<Duration>,
    marks: Vec<(u64, Duration)>,
    events: Vec<ClockEvent>,
    next_mark_id: u64,
}

/// Clock returning scripted wall-clock and monotonic samples.
struct FakeClock {
    state: Arc<Mutex<FakeClockState>>,
}

impl FakeClock {
    fn new(
        wall_samples: impl IntoIterator<Item = SystemTime>,
        elapsed_by_mark: impl IntoIterator<Item = Duration>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeClockState {
                wall_samples: wall_samples.into_iter().collect(),
                elapsed_by_mark: elapsed_by_mark.into_iter().collect(),
                marks: Vec::new(),
                events: Vec::new(),
                next_mark_id: 1,
            })),
        }
    }

    fn shared_state(&self) -> Arc<Mutex<FakeClockState>> {
        Arc::clone(&self.state)
    }

    fn events(&self) -> Vec<ClockEvent> {
        let state = self
            .state
            .lock()
            .expect("fake clock state lock should succeed");
        state.events.clone()
    }
}

impl AcquisitionClock for FakeClock {
    type Mark = FakeMark;

    fn wall_now(&self) -> SystemTime {
        let mut state = self
            .state
            .lock()
            .expect("fake clock state lock should succeed");
        state.events.push(ClockEvent::WallNow);
        state
            .wall_samples
            .pop_front()
            .expect("scripted wall-clock sample should exist")
    }

    fn mark(&self) -> FakeMark {
        let mut state = self
            .state
            .lock()
            .expect("fake clock state lock should succeed");
        let id = state.next_mark_id;
        state.next_mark_id += 1;
        let elapsed = state
            .elapsed_by_mark
            .pop_front()
            .expect("scripted elapsed duration should exist");
        state.marks.push((id, elapsed));
        state.events.push(ClockEvent::Mark);
        FakeMark(id)
    }

    fn elapsed_since(&self, mark: &FakeMark) -> Duration {
        let mut state = self
            .state
            .lock()
            .expect("fake clock state lock should succeed");
        state.events.push(ClockEvent::Elapsed);
        state
            .marks
            .iter()
            .find_map(|(id, elapsed)| (*id == mark.0).then_some(*elapsed))
            .expect("mark should have a scripted elapsed duration")
    }
}

/// Secret that records when the adapter exposes it for conversion.
struct ProbeSecret {
    value: String,
    state: Arc<Mutex<FakeClockState>>,
}

impl ExposeSecret<str> for ProbeSecret {
    fn expose_secret(&self) -> &str {
        self.state
            .lock()
            .expect("fake clock state lock should succeed")
            .events
            .push(ClockEvent::ExposeSecret);
        &self.value
    }
}

fn run_scripted_acquisition(
    clock: &FakeClock,
    buffer: Duration,
) -> Result<InstallationAccessToken, GitHubError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime should build");
    runtime.block_on(acquire_with_clock(
        clock,
        INSTALLATION_ID,
        buffer,
        |_chrono_buffer| async { Ok(SecretString::from(String::from(FIXTURE_TOKEN))) },
    ))
}

#[rstest]
fn adapter_sampling_rejects_delay_and_backwards_clock_adjustment(acquired_at: SystemTime) {
    let wall_post = timestamp_after(acquired_at, -499);
    let clock = FakeClock::new(
        [acquired_at, wall_post],
        [Duration::from_secs(401), Duration::from_secs(1)],
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime should build");
    let recorder = RecordingMetrics::default();
    let result = metrics::with_local_recorder(&recorder, || {
        runtime.block_on(acquire_with_clock(
            &clock,
            INSTALLATION_ID,
            Duration::from_secs(3_300),
            |_chrono_buffer| {
                let secret = ProbeSecret {
                    value: String::from(FIXTURE_TOKEN),
                    state: clock.shared_state(),
                };
                async move { Ok(secret) }
            },
        ))
    });

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "delayed backwards clock sample must reject the token, got: {result:?}",
    );
    assert_eq!(
        clock.events(),
        vec![
            ClockEvent::Mark,
            ClockEvent::WallNow,
            ClockEvent::Mark,
            ClockEvent::Elapsed,
            ClockEvent::ExposeSecret,
            ClockEvent::WallNow,
            ClockEvent::Elapsed,
        ],
        "request latency must be sampled before secret conversion, and wall clock before guard elapsed",
    );
    let histograms = recorder.histogram_events();
    let latency = histograms
        .iter()
        .find(|event| event.name == "podbot.github.installation_token.latency_seconds")
        .expect("request-latency histogram should be recorded");
    assert!(
        latency.value >= 1.0 && latency.value < 2.0,
        "request-latency metric must use the request timer (1s), not the guard timer (401s): {}",
        latency.value,
    );
}

#[rstest]
fn adapter_sampling_rejects_forward_clock_adjustment(acquired_at: SystemTime) {
    let clock = FakeClock::new(
        [acquired_at, timestamp_after(acquired_at, 3_600)],
        [Duration::from_secs(1), Duration::from_secs(1)],
    );

    let result = run_scripted_acquisition(&clock, Duration::from_secs(300));

    assert!(
        matches!(result, Err(GitHubError::TokenExpired)),
        "forward clock adjustment must reject an expired token, got: {result:?}",
    );
}

#[rstest]
fn adapter_sampling_accepts_token_beyond_buffer(acquired_at: SystemTime, expiry_buffer: Duration) {
    let clock = FakeClock::new(
        [acquired_at, timestamp_after(acquired_at, 1)],
        [Duration::from_secs(1), Duration::from_secs(1)],
    );

    let result = run_scripted_acquisition(&clock, expiry_buffer);

    let token = result.expect("token beyond the buffer should be accepted");
    assert_eq!(token.token(), FIXTURE_TOKEN);
    assert_eq!(token.acquired_at(), acquired_at);
}
