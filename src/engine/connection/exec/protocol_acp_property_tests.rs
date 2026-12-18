//! Property tests for the ACP first-frame boundary and reader contract.
//!
//! Generates frame lengths around `MAX_FIRST_FRAME_BYTES`, newline positions,
//! and arbitrary chunk splits across the full input to check byte preservation,
//! boundary outcomes, preserved remainder bytes, and the single-counter
//! invariant.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use proptest::prelude::*;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use crate::engine::connection::exec::acp_helpers::{
    MAX_FIRST_FRAME_BYTES, forward_initial_acp_frame_async,
};
use crate::engine::connection::exec::acp_mask::mask_acp_initialize_frame;
use crate::engine::connection::exec::acp_metrics::{
    InitialFrameOutcome, record_initial_frame_outcome,
};
use crate::engine::connection::exec::acp_test_support::{
    RecordingWriter, TEST_CONTAINER_ID, with_recorded_metrics,
};
use crate::github::test_support::RecordingMetrics;

/// Async reader that yields pre-chunked data and then reports EOF.
struct ChunkedReader {
    chunks: VecDeque<Vec<u8>>,
}

impl ChunkedReader {
    fn new(chunks: Vec<Vec<u8>>) -> Self {
        Self {
            chunks: VecDeque::from(chunks),
        }
    }

    fn fill_next_chunk(&mut self, buf: &mut tokio::io::ReadBuf<'_>) -> io::Result<()> {
        loop {
            let Some(chunk) = self.chunks.pop_front() else {
                return Ok(());
            };
            if chunk.is_empty() {
                continue;
            }
            let take = chunk.len().min(buf.remaining());
            let Some(prefix) = chunk.get(..take) else {
                return Err(io::Error::other(
                    "chunked reader slice exceeded available bytes",
                ));
            };
            buf.put_slice(prefix);
            if let Some(rest) = chunk.get(take..) {
                self.chunks.push_front(rest.to_vec());
            }
            return Ok(());
        }
    }
}

impl AsyncRead for ChunkedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(self.fill_next_chunk(buf))
    }
}

/// Poll a future that is expected to complete without suspension.
fn poll_ready<F: std::future::Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    let mut pinned = std::pin::pin!(future);
    match pinned.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("chunked property reader should never suspend"),
    }
}

/// Split `bytes` at generated selector offsets plus an optional near-limit cut.
fn split_chunks(
    selectors: &[prop::sample::Index],
    near_limit_split: Option<usize>,
    bytes: &[u8],
) -> Vec<Vec<u8>> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut cuts: Vec<usize> = selectors
        .iter()
        .map(|selector| selector.index(bytes.len()))
        .collect();
    if let Some(cut) = near_limit_split {
        cuts.push(cut);
    }
    cuts.retain(|cut| *cut > 0 && *cut < bytes.len());
    cuts.sort_unstable();
    cuts.dedup();

    let mut chunks = Vec::new();
    let mut start = 0;
    for end in cuts {
        if let Some(chunk) = bytes.get(start..end) {
            chunks.push(chunk.to_vec());
        }
        start = end;
    }
    if let Some(rest) = bytes.get(start..) {
        chunks.push(rest.to_vec());
    }
    chunks
}

/// Run the direct initial-frame path, then read all remaining bytes.
fn run_plan(chunks: Vec<Vec<u8>>) -> (io::Result<()>, Vec<u8>, Vec<u8>, RecordingMetrics) {
    let reader = ChunkedReader::new(chunks);
    let mut buffered_stdin = tokio::io::BufReader::with_capacity(1024, reader);
    let writer = RecordingWriter::new();
    let forwarded = writer.clone();
    let mut container_input: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(writer);
    let recorder = RecordingMetrics::default();
    let (forward_result, read_result, remaining) = poll_ready(with_recorded_metrics(
        async {
            let forward_result = forward_initial_acp_frame_async(
                &mut buffered_stdin,
                &mut container_input,
                TEST_CONTAINER_ID,
                record_initial_frame_outcome,
            )
            .await;
            let mut remaining = Vec::new();
            let read_result = buffered_stdin.read_to_end(&mut remaining).await;
            (forward_result, read_result, remaining)
        },
        recorder.clone(),
    ));
    let result = forward_result.and_then(|()| read_result.map(|_| ()));
    (result, forwarded.snapshot(), remaining, recorder)
}

/// Return the bounded outcome label of a single recorded counter event.
fn recorded_outcome(recorder: &RecordingMetrics) -> Option<String> {
    let events = recorder.events();
    let first = events.first()?;
    first
        .labels
        .iter()
        .find(|(key, _)| key == "outcome")
        .map(|(_, value)| value.clone())
}

fn build_frame(length: usize, newline_at: Option<usize>) -> Vec<u8> {
    let mut bytes = vec![b'x'; length];
    if let Some(position) = newline_at
        && let Some(slot) = bytes.get_mut(position)
    {
        *slot = b'\n';
    }
    bytes
}

fn assert_one_counter(recorder: &RecordingMetrics, expected: InitialFrameOutcome) {
    assert_eq!(
        recorder.events().len(),
        1,
        "exactly one counter event per frame"
    );
    assert_eq!(
        recorded_outcome(recorder),
        Some(String::from(expected.label()))
    );
}

proptest! {
    #[test]
    fn first_frame_boundary_matches_outcome_and_preserves_bytes(
        length in 0_usize..=MAX_FIRST_FRAME_BYTES + 32,
        has_newline in any::<bool>(),
        newline_selector in any::<prop::sample::Index>(),
        split_selectors in prop::collection::vec(any::<prop::sample::Index>(), 1..=32),
        near_limit_split in prop::option::of(
            MAX_FIRST_FRAME_BYTES.saturating_sub(16)
                ..=MAX_FIRST_FRAME_BYTES + 16
        ),
    ) {
        let newline_at = if has_newline && length > 0 {
            Some(newline_selector.index(length))
        } else {
            None
        };
        let bytes = build_frame(length, newline_at);
        let newline_within_limit =
            newline_at.filter(|position| *position < MAX_FIRST_FRAME_BYTES);
        let expected_masked_frame = newline_within_limit
            .and_then(|position| bytes.get(..=position))
            .map(mask_acp_initialize_frame);
        let fallback_outcome = if bytes.len() >= MAX_FIRST_FRAME_BYTES {
            InitialFrameOutcome::Oversized
        } else {
            InitialFrameOutcome::EofBeforeNewline
        };
        let expected_outcome = expected_masked_frame
            .as_ref()
            .map_or(fallback_outcome, |decision| decision.outcome);
        let consumed = newline_within_limit.map_or_else(
            || bytes.len().min(MAX_FIRST_FRAME_BYTES),
            |position| position + 1,
        );
        let expected_remaining = bytes.get(consumed..).unwrap_or_default();
        let chunks = split_chunks(&split_selectors, near_limit_split, &bytes);
        let (result, forwarded, remaining, recorder) = run_plan(chunks);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        assert_one_counter(&recorder, expected_outcome);
        prop_assert_eq!(remaining.as_slice(), expected_remaining);
        prop_assert_eq!(
            expected_outcome == InitialFrameOutcome::Oversized,
            newline_within_limit.is_none() && length >= MAX_FIRST_FRAME_BYTES,
            "oversized must hold exactly when the limit is reached without a newline"
        );

        match expected_outcome {
            InitialFrameOutcome::Oversized => {
                let expected = bytes
                    .get(..MAX_FIRST_FRAME_BYTES)
                    .ok_or_else(|| TestCaseError::fail("oversized frame slice missing"))?;
                prop_assert_eq!(forwarded.as_slice(), expected);
            }
            InitialFrameOutcome::EofBeforeNewline => {
                prop_assert_eq!(forwarded, bytes);
            }
            InitialFrameOutcome::Masked => {
                let decision = expected_masked_frame
                    .ok_or_else(|| TestCaseError::fail("masked outcome needs a frame"))?;
                prop_assert_eq!(forwarded, decision.bytes);
            }
            InitialFrameOutcome::NotMaskable
            | InitialFrameOutcome::DeserializationFailed => {
                let position = newline_within_limit
                    .ok_or_else(|| TestCaseError::fail("unchanged outcome needs a newline"))?;
                let expected = bytes
                    .get(..=position)
                    .ok_or_else(|| TestCaseError::fail("unchanged frame slice missing"))?;
                prop_assert_eq!(forwarded.as_slice(), expected);
            }
            InitialFrameOutcome::SerializationFailed => {
                prop_assert!(false, "default serializer cannot fail");
            }
        }
    }
}

proptest! {
    #[test]
    fn non_maskable_json_frames_forward_unchanged_under_chunking(
        trailing_len in 0_usize..=MAX_FIRST_FRAME_BYTES + 32,
        split_selectors in prop::collection::vec(any::<prop::sample::Index>(), 1..=32),
        near_limit_split in prop::option::of(
            MAX_FIRST_FRAME_BYTES.saturating_sub(16)
                ..=MAX_FIRST_FRAME_BYTES + 16
        ),
    ) {
        let mut bytes = super::session_new_bytes();
        let frame_len = bytes.len() + 1;
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'y', trailing_len));
        let expected_frame = bytes
            .get(..frame_len)
            .ok_or_else(|| TestCaseError::fail("expected frame slice missing"))?
            .to_vec();
        let expected_remaining = bytes
            .get(frame_len..)
            .ok_or_else(|| TestCaseError::fail("expected remainder slice missing"))?
            .to_vec();
        let chunks = split_chunks(&split_selectors, near_limit_split, &bytes);
        let (result, forwarded, remaining, recorder) = run_plan(chunks);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        prop_assert_eq!(forwarded, expected_frame);
        prop_assert_eq!(remaining, expected_remaining);
        assert_one_counter(&recorder, InitialFrameOutcome::NotMaskable);
    }
}

proptest! {
    #[test]
    fn maskable_initialize_frames_forward_masked_bytes_under_chunking(
        line_ending in prop::sample::select(vec!["\n", "\r\n"]),
        trailing_len in 0_usize..=MAX_FIRST_FRAME_BYTES + 32,
        split_selectors in prop::collection::vec(any::<prop::sample::Index>(), 1..=32),
        near_limit_split in prop::option::of(
            MAX_FIRST_FRAME_BYTES.saturating_sub(16)
                ..=MAX_FIRST_FRAME_BYTES + 16
        ),
    ) {
        let mut bytes = super::initialize_frame(line_ending)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        let frame_len = bytes.len();
        let expected = mask_acp_initialize_frame(&bytes);
        prop_assert_eq!(expected.outcome, InitialFrameOutcome::Masked);
        bytes.extend(std::iter::repeat_n(b'z', trailing_len));
        let expected_remaining = bytes
            .get(frame_len..)
            .ok_or_else(|| TestCaseError::fail("expected remainder slice missing"))?
            .to_vec();
        let chunks = split_chunks(&split_selectors, near_limit_split, &bytes);
        let (result, forwarded, remaining, recorder) = run_plan(chunks);

        prop_assert!(result.is_ok(), "forwarding should succeed: {result:?}");
        prop_assert_eq!(forwarded, expected.bytes);
        prop_assert_eq!(remaining, expected_remaining);
        assert_one_counter(&recorder, InitialFrameOutcome::Masked);
    }
}
