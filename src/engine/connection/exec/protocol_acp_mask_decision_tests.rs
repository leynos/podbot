//! Pure decision tests for ACP initialize-frame masking.
//!
//! The masker returns a decision without emitting diagnostics or metrics; the
//! reader and forwarding boundaries own observability side effects.

use std::io;

use rstest::rstest;

use super::{
    initialize_frame, malformed_initialize_bytes, mask_acp_initialize_frame, session_new_bytes,
};
use crate::engine::connection::exec::acp_mask::{
    MaskDecision, mask_acp_initialize_frame_with_serializer,
};
use crate::engine::connection::exec::acp_metrics::InitialFrameOutcome;
use crate::engine::connection::exec::acp_test_support::{SharedLogBuffer, debug_tracing_dispatch};
use crate::github::test_support::RecordingMetrics;

/// Pure masking decisions exercised by the synchronous table.
#[derive(Clone, Copy, Debug)]
enum SyncDecisionCase {
    Masked,
    NotMaskable,
    MalformedJson,
    SerializationFailure,
}

impl SyncDecisionCase {
    const fn outcome(self) -> InitialFrameOutcome {
        match self {
            Self::Masked => InitialFrameOutcome::Masked,
            Self::NotMaskable => InitialFrameOutcome::NotMaskable,
            Self::MalformedJson => InitialFrameOutcome::DeserializationFailed,
            Self::SerializationFailure => InitialFrameOutcome::SerializationFailed,
        }
    }

    fn frame(self) -> Result<Vec<u8>, serde_json::Error> {
        match self {
            Self::Masked => initialize_frame("\n"),
            Self::NotMaskable => {
                let mut frame = session_new_bytes();
                frame.push(b'\n');
                Ok(frame)
            }
            Self::MalformedJson => Ok(malformed_initialize_bytes()),
            Self::SerializationFailure => initialize_frame("\r\n"),
        }
    }

    fn run(self, frame: &[u8]) -> MaskDecision {
        match self {
            Self::SerializationFailure => mask_acp_initialize_frame_with_serializer(
                frame,
                |_| -> Result<Vec<u8>, serde_json::Error> {
                    Err(serde_json::Error::io(io::Error::other(
                        "injected serialization failure",
                    )))
                },
            ),
            Self::Masked | Self::NotMaskable | Self::MalformedJson => {
                mask_acp_initialize_frame(frame)
            }
        }
    }
}

#[rstest]
#[case::masked(SyncDecisionCase::Masked)]
#[case::not_maskable(SyncDecisionCase::NotMaskable)]
#[case::malformed_json(SyncDecisionCase::MalformedJson)]
#[case::serialization_failure(SyncDecisionCase::SerializationFailure)]
fn masking_decisions_return_outcome_without_observability_side_effects(
    #[case] case: SyncDecisionCase,
) {
    let frame = case.frame().expect("test frame should serialize");
    let buffer = SharedLogBuffer::new();
    let dispatch = debug_tracing_dispatch(buffer.clone());
    let recorder = RecordingMetrics::default();
    let decision = tracing::dispatcher::with_default(&dispatch, || {
        metrics::with_local_recorder(&recorder, || case.run(&frame))
    });

    assert_eq!(decision.outcome, case.outcome());
    assert!(
        recorder.events().is_empty(),
        "pure masking must not record metrics"
    );
    let logs = buffer.contents();
    assert!(
        logs.is_empty(),
        "pure masking must not emit diagnostics: {logs}"
    );
    if matches!(case, SyncDecisionCase::Masked) {
        assert_ne!(
            decision.bytes, frame,
            "masking should rewrite a maskable frame"
        );
    } else {
        assert_eq!(
            decision.bytes, frame,
            "{case:?} should preserve the original bytes"
        );
    }
}
