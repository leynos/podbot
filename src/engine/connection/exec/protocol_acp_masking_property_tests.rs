//! Property-based tests for ACP frame masking and line-ending splitting.
//!
//! These properties exercise the pure transformation helpers over generated
//! JSON values and byte sequences. They verify blocked capability removal,
//! preservation of unrelated fields and line endings, and byte-identical
//! pass-through for unmaskable frames.

use proptest::prelude::*;
use serde_json::{Map, Value};

use super::{
    MaskingCase, PARAMS_RESERVED_KEYS, capabilities_other_map_strategy, extra_map_strategy,
    frame_bytes_strategy, initialize_frame_with_capabilities, json_value_strategy,
    line_ending_strategy, mask_acp_initialize_frame, masking_case_strategy,
    split_frame_line_ending,
};
use crate::engine::connection::exec::acp_helpers::{
    ACP_FILE_SYSTEM_CAPABILITY, ACP_TERMINAL_CAPABILITY,
};

const INVALID_UTF8_SLOT: &str = "__podbot_invalid_utf8_slot__";

fn verify_top_level_fields(message: &Value, case: &MaskingCase) -> Result<(), TestCaseError> {
    let top = message
        .as_object()
        .ok_or_else(|| TestCaseError::fail("masked initialize frame must remain a JSON object"))?;
    prop_assert_eq!(
        top.len(),
        4 + case.extra_top.len(),
        "masked frame should not add or drop top-level fields"
    );
    prop_assert_eq!(
        top.get("jsonrpc").and_then(Value::as_str),
        Some("2.0"),
        "jsonrpc version should be preserved"
    );
    prop_assert_eq!(top.get("id"), Some(&case.id), "id should be preserved");
    prop_assert_eq!(
        top.get("method").and_then(Value::as_str),
        Some("initialize"),
        "method should be preserved"
    );
    for (key, value) in &case.extra_top {
        prop_assert_eq!(
            top.get(key),
            Some(value),
            "top-level field {} should be preserved",
            key
        );
    }
    let params = top
        .get("params")
        .and_then(Value::as_object)
        .ok_or_else(|| TestCaseError::fail("masked frame should retain initialize params"))?;
    verify_params_fields(params, case)
}

fn verify_params_fields(
    params: &Map<String, Value>,
    case: &MaskingCase,
) -> Result<(), TestCaseError> {
    let expects_capabilities_field =
        !(case.has_blocked_capability && case.other_capabilities.is_empty());
    let expected_params_len = case.extra_params.len() + usize::from(expects_capabilities_field);
    prop_assert_eq!(
        params.len(),
        expected_params_len,
        "masked params should not add or drop fields"
    );
    for (key, value) in &case.extra_params {
        prop_assert_eq!(
            params.get(key),
            Some(value),
            "params field {} should be preserved",
            key
        );
    }
    if expects_capabilities_field {
        let capabilities = params
            .get("clientCapabilities")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                TestCaseError::fail("clientCapabilities should remain an object when expected")
            })?;
        prop_assert!(
            !capabilities.contains_key(ACP_TERMINAL_CAPABILITY),
            "terminal capability should be removed"
        );
        prop_assert!(
            !capabilities.contains_key(ACP_FILE_SYSTEM_CAPABILITY),
            "fs capability should be removed"
        );
        prop_assert_eq!(
            capabilities.len(),
            case.other_capabilities.len(),
            "clientCapabilities should contain exactly the unblocked keys"
        );
        for (key, value) in &case.other_capabilities {
            prop_assert_eq!(
                capabilities.get(key),
                Some(value),
                "capability {} should be preserved",
                key
            );
        }
        if !case.has_blocked_capability && case.other_capabilities.is_empty() {
            prop_assert!(
                capabilities.is_empty(),
                "empty capability map without blocked keys should remain present and empty"
            );
        }
    } else {
        prop_assert!(
            !params.contains_key("clientCapabilities"),
            "clientCapabilities should be removed when only blocked keys were present"
        );
    }
    Ok(())
}

proptest! {
    #[test]
    fn mask_acp_initialize_frame_masks_blocked_capabilities_and_preserves_fields(
        case in masking_case_strategy(),
    ) {
        let mut frame = serde_json::to_vec(&case.message)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        frame.extend_from_slice(case.line_ending.as_bytes());

        let masked = mask_acp_initialize_frame(&frame);
        let (masked_payload, output_ending) = split_frame_line_ending(&masked);
        prop_assert_eq!(
            output_ending,
            case.line_ending.as_bytes(),
            "line ending should be preserved unchanged"
        );
        prop_assert!(
            !masked_payload.contains(&b'\n'),
            "masked payload should not contain a raw newline"
        );
        prop_assert!(
            !masked_payload.ends_with(b"\r"),
            "masked payload should not end with a raw carriage return"
        );
        if !case.has_blocked_capability {
            prop_assert_eq!(
                &masked,
                &frame,
                "frames without blocked capabilities must be forwarded verbatim"
            );
        }
        let masked_message: Value = serde_json::from_slice(masked_payload)
            .map_err(|error| TestCaseError::fail(format!("masked frame should be valid JSON: {error}")))?;
        verify_top_level_fields(&masked_message, &case)?;
    }
}

proptest! {
    #[test]
    fn split_frame_line_ending_preserves_payload_and_prefers_crlf(
        bytes in frame_bytes_strategy(),
    ) {
        let (payload, ending) = split_frame_line_ending(&bytes);
        let mut reconstructed = payload.to_vec();
        reconstructed.extend_from_slice(ending);
        prop_assert_eq!(
            reconstructed,
            bytes.clone(),
            "payload and line ending should reconstruct the input"
        );
        prop_assert!(
            ending == b"\r\n" || ending == b"\n" || ending.is_empty(),
            "line ending should be CRLF, LF or empty: {ending:?}"
        );
        let expected_ending: &[u8] = if bytes.ends_with(b"\r\n") {
            b"\r\n"
        } else if bytes.ends_with(b"\n") {
            b"\n"
        } else {
            b""
        };
        prop_assert_eq!(
            ending,
            expected_ending,
            "CRLF should take precedence over LF and missing endings should stay empty"
        );
        prop_assert_eq!(
            payload.len(),
            bytes.len().saturating_sub(expected_ending.len()),
            "payload should retain every byte before the line ending"
        );
    }
}

proptest! {
    #[test]
    fn mask_acp_initialize_frame_forwards_invalid_json_unchanged(
        bytes in prop::collection::vec(any::<u8>(), 0..=256),
    ) {
        prop_assume!(serde_json::from_slice::<Value>(&bytes).is_err());
        prop_assert_eq!(
            mask_acp_initialize_frame(&bytes),
            bytes,
            "arbitrary non-JSON bytes must be forwarded byte-for-byte"
        );
    }
}

fn invalid_utf8_sequence_strategy() -> impl Strategy<Value = Vec<u8>> {
    prop::sample::select(vec![
        vec![0xFF],
        vec![0xFE],
        vec![0xC0, 0xAF],
        vec![0xE0, 0x80],
        vec![0xF5],
    ])
}

proptest! {
    #[test]
    fn mask_acp_initialize_frame_forwards_invalid_utf8_frames_unchanged(
        position in 0..INVALID_UTF8_SLOT.len(),
        invalid_bytes in invalid_utf8_sequence_strategy(),
        line_ending in line_ending_strategy(),
    ) {
        let capabilities = serde_json::json!({
            "terminal": true,
            "fs": { "readTextFile": true },
            "note": INVALID_UTF8_SLOT,
        });
        let frame = initialize_frame_with_capabilities(&capabilities, line_ending)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        prop_assert!(
            serde_json::from_slice::<Value>(&frame).is_ok(),
            "initialize fixture should be valid JSON before injection"
        );
        let marker_offset = frame
            .windows(INVALID_UTF8_SLOT.len())
            .position(|window| window == INVALID_UTF8_SLOT.as_bytes())
            .ok_or_else(|| TestCaseError::fail("UTF-8 slot marker should appear in frame"))?;
        let cut = marker_offset.saturating_add(position);
        let prefix = frame
            .get(..cut)
            .ok_or_else(|| TestCaseError::fail("injection offset should lie within frame"))?;
        let suffix = frame
            .get(cut.saturating_add(1)..)
            .ok_or_else(|| TestCaseError::fail("injection suffix should lie within frame"))?;
        let mut injected = Vec::with_capacity(frame.len() + invalid_bytes.len());
        injected.extend_from_slice(prefix);
        injected.extend_from_slice(&invalid_bytes);
        injected.extend_from_slice(suffix);
        prop_assert!(
            serde_json::from_slice::<Value>(&injected).is_err(),
            "injected frame should not be valid UTF-8 JSON"
        );
        let masked = mask_acp_initialize_frame(&injected);
        prop_assert_eq!(
            masked,
            injected,
            "invalid UTF-8 frames must pass through byte-for-byte"
        );
    }
}

fn non_object_json_value_strategy() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|number| Value::Number(number.into())),
        any::<String>().prop_map(Value::String),
        prop::collection::vec(json_value_strategy(), 0..=3).prop_map(Value::Array),
    ]
}

fn blocked_capabilities_map_strategy() -> impl Strategy<Value = Map<String, Value>> {
    (
        capabilities_other_map_strategy(),
        prop::option::of(json_value_strategy()),
        prop::option::of(json_value_strategy()),
    )
        .prop_map(|(mut capabilities, terminal, fs)| {
            if let Some(value) = terminal {
                capabilities.insert(String::from(ACP_TERMINAL_CAPABILITY), value);
            }
            if let Some(value) = fs {
                capabilities.insert(String::from(ACP_FILE_SYSTEM_CAPABILITY), value);
            }
            capabilities
        })
}

fn initialize_params_with_capabilities_strategy() -> impl Strategy<Value = Value> {
    (
        blocked_capabilities_map_strategy(),
        extra_map_strategy(PARAMS_RESERVED_KEYS),
    )
        .prop_map(|(capabilities, mut extra_params)| {
            extra_params.insert(
                String::from("clientCapabilities"),
                Value::Object(capabilities),
            );
            Value::Object(extra_params)
        })
}

fn non_initialize_message_strategy() -> impl Strategy<Value = Value> {
    let other_method = (
        json_value_strategy(),
        json_value_strategy().prop_filter("method must differ from initialize", |value| {
            value.as_str() != Some("initialize")
        }),
        initialize_params_with_capabilities_strategy(),
    )
        .prop_map(|(id, method, params)| {
            let mut message = Map::new();
            message.insert(String::from("jsonrpc"), Value::String(String::from("2.0")));
            message.insert(String::from("id"), id);
            message.insert(String::from("method"), method);
            message.insert(String::from("params"), params);
            Value::Object(message)
        });
    let missing_method = (
        json_value_strategy(),
        initialize_params_with_capabilities_strategy(),
    )
        .prop_map(|(id, params)| {
            let mut message = Map::new();
            message.insert(String::from("jsonrpc"), Value::String(String::from("2.0")));
            message.insert(String::from("id"), id);
            message.insert(String::from("params"), params);
            Value::Object(message)
        });
    let non_object_params = non_object_json_value_strategy().prop_map(|params| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": params,
        })
    });
    let non_object_capabilities = (
        non_object_json_value_strategy(),
        extra_map_strategy(PARAMS_RESERVED_KEYS),
    )
        .prop_map(|(capabilities, mut params)| {
            params.insert(String::from("clientCapabilities"), capabilities);
            let mut message = Map::new();
            message.insert(String::from("jsonrpc"), Value::String(String::from("2.0")));
            message.insert(String::from("id"), Value::Number(1_i64.into()));
            message.insert(
                String::from("method"),
                Value::String(String::from("initialize")),
            );
            message.insert(String::from("params"), Value::Object(params));
            Value::Object(message)
        });
    prop_oneof![
        non_object_json_value_strategy(),
        other_method,
        missing_method,
        non_object_params,
        non_object_capabilities,
    ]
}

fn whitespace_strategy() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![Just(b' '), Just(b'\t'), Just(b'\r'), Just(b'\n')],
        0..=4,
    )
}

proptest! {
    #[test]
    fn mask_acp_initialize_frame_forwards_non_initialize_json_unchanged(
        message in non_initialize_message_strategy(),
        prefix in whitespace_strategy(),
        suffix in whitespace_strategy(),
    ) {
        let serialized = serde_json::to_vec(&message)
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        let mut frame = Vec::with_capacity(prefix.len() + serialized.len() + suffix.len());
        frame.extend_from_slice(&prefix);
        frame.extend_from_slice(&serialized);
        frame.extend_from_slice(&suffix);
        prop_assert!(
            serde_json::from_slice::<Value>(&frame).is_ok(),
            "non-initialize fixture should be valid JSON"
        );
        let masked = mask_acp_initialize_frame(&frame);
        prop_assert_eq!(
            masked,
            frame,
            "non-initialize JSON frames must pass through byte-for-byte"
        );
    }
}
