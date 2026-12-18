//! Pure ACP `initialize` frame masking decisions.
//!
//! This unit parses the first newline-delimited frame, removes blocked
//! `clientCapabilities`, and returns a [`MaskDecision`] without emitting
//! diagnostics or metrics. Observability side effects belong to the reader and
//! forwarding boundaries in `acp_helpers.rs` and `protocol_stdin.rs`.

use ortho_config::serde_json::{self, Value};

use super::acp_metrics::InitialFrameOutcome;

/// The JSON-RPC `method` value that identifies an ACP initialization request.
const ACP_INITIALIZE_METHOD: &str = "initialize";
/// The `params` field that carries the client's advertised ACP capabilities.
const ACP_CLIENT_CAPABILITIES_FIELD: &str = "clientCapabilities";
/// The `clientCapabilities` key for filesystem capability advertisements,
/// which are masked before the frame is forwarded to the container.
pub(super) const ACP_FILE_SYSTEM_CAPABILITY: &str = "fs";
/// The `clientCapabilities` key for terminal capability advertisements,
/// which are masked before the frame is forwarded to the container.
pub(super) const ACP_TERMINAL_CAPABILITY: &str = "terminal";

/// Pure masking decision for an ACP first frame.
///
/// The masker returns this value without emitting diagnostics or metrics; the
/// reader logs the decision and the forwarding boundary records its outcome.
pub(super) struct MaskDecision {
    pub(super) bytes: Vec<u8>,
    pub(super) outcome: InitialFrameOutcome,
    pub(super) failure: Option<MaskFailure>,
}

/// Diagnostic payload retained for errors detected by the pure masker.
pub(super) enum MaskFailure {
    Deserialization(serde_json::Error),
    Serialization(serde_json::Error),
}

impl MaskDecision {
    /// Build a decision that forwards `bytes` unchanged for `outcome`.
    pub(super) const fn unchanged(bytes: Vec<u8>, outcome: InitialFrameOutcome) -> Self {
        Self {
            bytes,
            outcome,
            failure: None,
        }
    }

    /// Build a decision retaining a parsing or serialization error for logging.
    const fn failed(bytes: Vec<u8>, outcome: InitialFrameOutcome, failure: MaskFailure) -> Self {
        Self {
            bytes,
            outcome,
            failure: Some(failure),
        }
    }
}

/// Rewrites an ACP `initialize` frame by removing `terminal` and `fs` from
/// `params.clientCapabilities`, then re-serializes the JSON preserving the
/// original line ending. Returns the original bytes unchanged on any parse or
/// serialization failure, or if no capabilities were removed, together with
/// the pure decision outcome for the caller to report.
pub(super) fn mask_acp_initialize_frame(frame: &[u8]) -> MaskDecision {
    mask_acp_initialize_frame_with_serializer(frame, serde_json::to_vec::<Value>)
}

/// Rewrites an ACP `initialize` frame using the supplied JSON serializer.
///
/// `serialize` is a narrow seam so tests can exercise the defensive
/// serialization-failure branch while production passes `serde_json::to_vec`.
/// For example, a serializer returning an error leaves `frame` byte-exact,
/// including whitespace and line endings. This function is pure with respect
/// to observability: it returns the outcome and any error detail without
/// logging or counting.
pub(super) fn mask_acp_initialize_frame_with_serializer<F>(
    frame: &[u8],
    serialize: F,
) -> MaskDecision
where
    F: FnOnce(&Value) -> Result<Vec<u8>, serde_json::Error>,
{
    let (payload, line_ending) = split_frame_line_ending(frame);

    let mut message = match parse_masked_frame_payload(payload) {
        Ok(value) => value,
        Err(error) => {
            return MaskDecision::failed(
                frame.to_vec(),
                InitialFrameOutcome::DeserializationFailed,
                MaskFailure::Deserialization(error),
            );
        }
    };

    if !remove_masked_acp_capabilities(&mut message) {
        return MaskDecision::unchanged(frame.to_vec(), InitialFrameOutcome::NotMaskable);
    }

    let mut serialized = match serialize_masked_message(&message, serialize) {
        Ok(serialized) => serialized,
        Err(error) => {
            return MaskDecision::failed(
                frame.to_vec(),
                InitialFrameOutcome::SerializationFailed,
                MaskFailure::Serialization(error),
            );
        }
    };
    serialized.extend_from_slice(line_ending);
    MaskDecision {
        bytes: serialized,
        outcome: InitialFrameOutcome::Masked,
        failure: None,
    }
}

/// Parse a first-frame JSON payload without reporting the failure.
fn parse_masked_frame_payload(payload: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(payload)
}

/// Serialize a masked message without reporting the failure.
fn serialize_masked_message<F>(message: &Value, serialize: F) -> Result<Vec<u8>, serde_json::Error>
where
    F: FnOnce(&Value) -> Result<Vec<u8>, serde_json::Error>,
{
    serialize(message)
}

/// Splits a newline-delimited frame into its JSON payload and trailing line
/// ending bytes (`\n` or `\r\n`). Returns the original slice as the payload
/// with an empty line-ending slice when no recognized line ending is present.
pub(super) fn split_frame_line_ending(frame: &[u8]) -> (&[u8], &[u8]) {
    if let Some(stripped) = frame.strip_suffix(b"\r\n") {
        return (stripped, b"\r\n");
    }

    if let Some(stripped) = frame.strip_suffix(b"\n") {
        return (stripped, b"\n");
    }

    (frame, b"")
}

/// Remove `terminal` and `fs` from `params.clientCapabilities` in an ACP
/// `initialize` message. Returns `true` when at least one capability was
/// removed.
fn remove_masked_acp_capabilities(message: &mut Value) -> bool {
    if message.get("method").and_then(Value::as_str) != Some(ACP_INITIALIZE_METHOD) {
        return false;
    }

    let Some(params) = message.get_mut("params").and_then(Value::as_object_mut) else {
        return false;
    };

    let Some(client_capabilities) = params
        .get_mut(ACP_CLIENT_CAPABILITIES_FIELD)
        .and_then(Value::as_object_mut)
    else {
        return false;
    };

    let removed_terminal = client_capabilities
        .remove(ACP_TERMINAL_CAPABILITY)
        .is_some();
    let removed_fs = client_capabilities
        .remove(ACP_FILE_SYSTEM_CAPABILITY)
        .is_some();
    if !removed_terminal && !removed_fs {
        return false;
    }

    if client_capabilities.is_empty() {
        params.remove(ACP_CLIENT_CAPABILITIES_FIELD);
    }

    true
}
