//! Metrics for Agentic Control Protocol (ACP) initialization-frame masking.
//!
//! Records one bounded counter increment for each decision made while
//! inspecting the first ACP frame. Outcome labels stay low-cardinality:
//! container identifiers and error text never appear in metric labels.

/// Decision recorded for an inspected first ACP frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InitialFrameOutcome {
    /// A maskable `initialize` request was rewritten before forwarding.
    Masked,
    /// The frame could not be parsed as JSON.
    DeserializationFailed,
    /// The rewritten frame could not be serialized back to JSON.
    SerializationFailed,
    /// The frame was not a maskable `initialize` request.
    NotMaskable,
    /// The bounded read reached the first-frame byte limit without a newline.
    Oversized,
    /// Host stdin reached end of file before a newline-delimited frame.
    EofBeforeNewline,
}

impl InitialFrameOutcome {
    /// Return the bounded `outcome` label value for this decision.
    ///
    /// For example, `InitialFrameOutcome::Masked.label()` returns `"masked"`.
    #[must_use]
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Masked => "masked",
            Self::DeserializationFailed => "deserialization_failed",
            Self::SerializationFailed => "serialization_failed",
            Self::NotMaskable => "not_maskable",
            Self::Oversized => "oversized",
            Self::EofBeforeNewline => "eof_before_newline",
        }
    }
}

/// Record one inspected first-frame decision.
///
/// Counts decisions rather than successful writes or channel sends. Both the
/// direct-writer and channel forwarding routes call this shared path so their
/// counters stay identical.
pub(super) fn record_initial_frame_outcome(outcome: InitialFrameOutcome) {
    metrics::counter!(
        "podbot.acp.initialize_frames.total",
        "operation" => "acp_initialize",
        "outcome" => outcome.label(),
    )
    .increment(1);
}
