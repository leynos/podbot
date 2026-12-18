//! Adapter-level clock sampling tests for installation-token acquisition.
//!
//! Exercise [`acquire_with_clock`] with a scripted clock to validate sampling
//! order, delay handling, and wall-clock adjustments.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use rstest::rstest;
use secrecy::{ExposeSecret, SecretString};

use super::super::acquisition::{AcquisitionClock, AcquisitionOutcome, acquire_with_clock};
use super::super::observability::finish_acquisition;
use super::buffer_tests::timestamp_after;
use super::{FIXTURE_TOKEN, INSTALLATION_ID, acquired_at, expiry_buffer};
use crate::error::GitHubError;
use crate::github::test_support::RecordingMetrics;

/// Opaque monotonic mark issued by [`FakeClock`].
#[derive(Clone, Copy)]
pub(super) struct FakeMark(u64);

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
    mark_times: VecDeque<Duration>,
    marks: Vec<(u64, Duration)>,
    events: Vec<ClockEvent>,
    next_mark_id: u64,
}

/// Clock returning scripted wall-clock and monotonic samples.
pub(super) struct FakeClock {
    state: Arc<Mutex<FakeClockState>>,
}

impl FakeClock {
    pub(super) fn new(
        wall_samples: impl IntoIterator<Item = SystemTime>,
        mark_times: impl IntoIterator<Item = Duration>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeClockState {
                wall_samples: wall_samples.into_iter().collect(),
                mark_times: mark_times.into_iter().collect(),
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
        let time = state
            .mark_times
            .pop_front()
            .expect("scripted mark time should exist");
        state.marks.push((id, time));
        state.events.push(ClockEvent::Mark);
        FakeMark(id)
    }

    fn elapsed_between(&self, earlier: &FakeMark, later: &FakeMark) -> Duration {
        let mut state = self
            .state
            .lock()
            .expect("fake clock state lock should succeed");
        state.events.push(ClockEvent::Elapsed);
        let earlier_time = state
            .marks
            .iter()
            .find_map(|(id, time)| (*id == earlier.0).then_some(*time))
            .expect("earlier mark should have a scripted time");
        let later_time = state
            .marks
            .iter()
            .find_map(|(id, time)| (*id == later.0).then_some(*time))
            .expect("later mark should have a scripted time");
        later_time
            .checked_sub(earlier_time)
            .expect("later mark time should not precede earlier mark time")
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

pub(super) fn current_thread_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime should build")
}

pub(super) fn run_scripted_acquisition(clock: &FakeClock, buffer: Duration) -> AcquisitionOutcome {
    current_thread_runtime().block_on(acquire_with_clock(clock, buffer, |_chrono_buffer| async {
        Ok(SecretString::from(String::from(FIXTURE_TOKEN)))
    }))
}

fn assert_rejected_at(
    clock: &FakeClock,
    buffer: Duration,
    expected_now: SystemTime,
    message: &str,
) {
    match run_scripted_acquisition(clock, buffer) {
        AcquisitionOutcome::Expired { rejection, .. } => {
            assert_eq!(rejection.now, Some(expected_now), "{message}");
        }
        other => panic!("{message}: {other:?}"),
    }
}

#[rstest]
fn adapter_sampling_rejects_delay_and_backwards_clock_adjustment(acquired_at: SystemTime) {
    let wall_post = timestamp_after(acquired_at, -499);
    let clock = FakeClock::new(
        [acquired_at, wall_post],
        [
            Duration::from_secs(0),
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(400),
            Duration::from_secs(401),
        ],
    );
    let runtime = current_thread_runtime();
    let recorder = RecordingMetrics::default();
    let outcome = runtime.block_on(acquire_with_clock(
        &clock,
        Duration::from_secs(3_300),
        |_chrono_buffer| {
            let secret = ProbeSecret {
                value: String::from(FIXTURE_TOKEN),
                state: clock.shared_state(),
            };
            async move { Ok(secret) }
        },
    ));
    let result = metrics::with_local_recorder(&recorder, || {
        finish_acquisition(outcome, INSTALLATION_ID, Duration::from_secs(3_300))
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
            ClockEvent::Mark,
            ClockEvent::Elapsed,
            ClockEvent::ExposeSecret,
            ClockEvent::Mark,
            ClockEvent::WallNow,
            ClockEvent::Mark,
            ClockEvent::Elapsed,
            ClockEvent::Elapsed,
        ],
        "request latency must be sampled before secret conversion, and both post-request elapsed durations must share one final mark",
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
        [
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(1),
            Duration::from_secs(1),
            Duration::from_secs(1),
        ],
    );

    let outcome = run_scripted_acquisition(&clock, Duration::from_secs(300));

    assert!(
        matches!(outcome, AcquisitionOutcome::Expired { .. }),
        "forward clock adjustment must reject an expired token, got: {outcome:?}",
    );
}

#[derive(Clone, Copy)]
struct PauseScenario {
    wall_offset_secs: i64,
    mark_secs: [u64; 5],
    buffer_secs: u64,
    expected_elapsed_secs: i64,
    message: &'static str,
}

#[rstest]
#[case::forward_adjustment_followed_by_delay(PauseScenario {
    wall_offset_secs: 3_500,
    mark_secs: [0, 0, 1, 1, 201],
    buffer_secs: 50,
    expected_elapsed_secs: 3_700,
    message: "the post-request wall sample must advance by elapsed time to the guard decision",
})]
#[case::backwards_adjustment_with_pause_before_final_mark(PauseScenario {
    wall_offset_secs: -499,
    mark_secs: [0, 1, 2, 200, 401],
    buffer_secs: 3_300,
    expected_elapsed_secs: 401,
    message: "the monotonic estimate must include a pause before the shared final mark",
})]
#[case::pause_after_wall_sample(PauseScenario {
    wall_offset_secs: 3_400,
    mark_secs: [0, 0, 1, 1, 201],
    buffer_secs: 50,
    expected_elapsed_secs: 3_600,
    message: "a pause after the wall sample must advance the wall estimate through the same final mark",
})]
fn adapter_sampling_rejects_clock_adjustment_with_pause(
    acquired_at: SystemTime,
    #[case] scenario: PauseScenario,
) {
    let clock = FakeClock::new(
        [
            acquired_at,
            timestamp_after(acquired_at, scenario.wall_offset_secs),
        ],
        scenario.mark_secs.map(Duration::from_secs),
    );

    assert_rejected_at(
        &clock,
        Duration::from_secs(scenario.buffer_secs),
        timestamp_after(acquired_at, scenario.expected_elapsed_secs),
        scenario.message,
    );
}

#[rstest]
fn adapter_sampling_accepts_token_beyond_buffer(acquired_at: SystemTime, expiry_buffer: Duration) {
    let clock = FakeClock::new(
        [acquired_at, timestamp_after(acquired_at, 1)],
        [
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(1),
            Duration::from_secs(1),
            Duration::from_secs(1),
        ],
    );

    let outcome = run_scripted_acquisition(&clock, expiry_buffer);
    let result = finish_acquisition(outcome, INSTALLATION_ID, expiry_buffer);

    let token = result.expect("token beyond the buffer should be accepted");
    assert_eq!(token.token(), FIXTURE_TOKEN);
    assert_eq!(token.acquired_at(), acquired_at);
}
