//! ACP capability masking tests for the protocol stdin proxy.
//!
//! This module hosts the shared test harness (recording writers, frame
//! builders, and the synchronous forwarding runner) and delegates the
//! individual test groups to sibling submodules.

use std::io;

use proptest::prelude::*;
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;

use super::*;
use crate::engine::connection::exec::acp_helpers::{
    ACP_FILE_SYSTEM_CAPABILITY, ACP_TERMINAL_CAPABILITY, MAX_FIRST_FRAME_BYTES,
    forward_initial_acp_frame_async, mask_acp_initialize_frame, read_and_mask_initial_acp_frame,
    split_frame_line_ending,
};
use crate::engine::connection::exec::acp_test_support::{
    ChunkedReader, RecordingWriter as RecordingInputWriter, build_host_stdin,
};

fn initialize_frame_with_capabilities(
    capabilities: &serde_json::Value,
    line_ending: &str,
) -> Result<Vec<u8>, serde_json::Error> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": capabilities,
            "clientInfo": {
                "name": "podbot-tests",
                "version": "1.0.0"
            }
        }
    });
    let mut frame = serde_json::to_vec(&payload)?;
    frame.extend_from_slice(line_ending.as_bytes());
    Ok(frame)
}

/// Builds the blocked `fs`/`terminal` capability object, optionally with an
/// unrelated `_meta` entry that masking must preserve.
fn blocked_capabilities(include_meta: bool) -> serde_json::Value {
    let mut capabilities = serde_json::json!({
        "fs": { "readTextFile": true, "writeTextFile": true },
        "terminal": true
    });
    if include_meta && let Some(object) = capabilities.as_object_mut() {
        object.insert(String::from("_meta"), serde_json::json!({ "custom": true }));
    }
    capabilities
}

fn initialize_frame(line_ending: &str) -> Result<Vec<u8>, serde_json::Error> {
    initialize_frame_with_capabilities(&blocked_capabilities(true), line_ending)
}

/// Builds a serialized ACP `initialize` frame whose `clientCapabilities`
/// contains only `_meta` (no blocked entries), terminated with `\n`.
pub(super) fn initialize_without_blocked_capabilities() -> Result<Vec<u8>, serde_json::Error> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "_meta": {
                    "custom": true
                }
            }
        }
    });

    let mut frame = serde_json::to_vec(&payload)?;
    frame.push(b'\n');
    Ok(frame)
}

fn initialize_with_only_blocked_capabilities(
    line_ending: &str,
) -> Result<Vec<u8>, serde_json::Error> {
    initialize_frame_with_capabilities(&blocked_capabilities(false), line_ending)
}

fn session_new_bytes() -> Vec<u8> {
    br#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/workspace"}}"#.to_vec()
}

/// Returns a byte sequence that is syntactically invalid JSON (missing the
/// closing `}`), used to verify that malformed frames are forwarded unchanged.
pub(super) fn malformed_initialize_bytes() -> Vec<u8> {
    br#"{"jsonrpc":"2.0","method":"initialize","params":{"clientCapabilities":{"terminal":true}}"#
        .to_vec()
}

fn parse_frame_payload(frame: &[u8]) -> Result<serde_json::Value, serde_json::Error> {
    let (payload, _) = split_frame_line_ending(frame);
    serde_json::from_slice(payload)
}

/// Verifies that the blocked `fs` and `terminal` capabilities have been
/// removed while unrelated entries survive, returning a descriptive error on
/// the first violated expectation.
fn check_masked_client_capabilities(message: &serde_json::Value) -> Result<(), String> {
    let caps = client_capabilities(message)
        .ok_or_else(|| String::from("clientCapabilities should remain present"))?;
    if caps.contains_key(ACP_FILE_SYSTEM_CAPABILITY) {
        return Err(String::from("fs capability should be removed"));
    }
    if caps.contains_key(ACP_TERMINAL_CAPABILITY) {
        return Err(String::from("terminal capability should be removed"));
    }
    if !caps.contains_key("_meta") {
        return Err(String::from("unrelated capabilities should remain"));
    }
    Ok(())
}

fn client_capabilities(
    message: &serde_json::Value,
) -> Option<&serde_json::Map<String, serde_json::Value>> {
    message
        .get("params")
        .and_then(serde_json::Value::as_object)
        .and_then(|params| params.get("clientCapabilities"))
        .and_then(serde_json::Value::as_object)
}

fn params(message: &serde_json::Value) -> Option<&serde_json::Map<String, serde_json::Value>> {
    message.get("params").and_then(serde_json::Value::as_object)
}

/// Runs ACP stdin forwarding synchronously with `rewrite_acp_initialize =
/// true`, returning the bytes written to the container input and whether
/// `poll_shutdown` was called.
pub(super) fn run_forwarding(host_stdin_bytes: &[u8]) -> io::Result<(Vec<u8>, bool)> {
    run_forwarding_with_rewrite(host_stdin_bytes, true)
}

fn run_forwarding_with_rewrite(
    host_stdin_bytes: &[u8],
    rewrite_acp_initialize: bool,
) -> io::Result<(Vec<u8>, bool)> {
    let runtime = tokio::runtime::Runtime::new()?;
    let host_stdin = runtime.block_on(build_host_stdin(host_stdin_bytes))?;
    let container_input = RecordingInputWriter::new();
    let recorder = container_input.clone();

    runtime.block_on(forward_host_stdin_to_exec_async(
        host_stdin,
        Box::pin(container_input),
        rewrite_acp_initialize,
    ))?;

    Ok((recorder.snapshot(), recorder.shutdown_observed()))
}

/// Constructs a host-stdin byte sequence containing a masked `initialize`
/// frame followed by a follow-up frame, and returns both the raw input bytes
/// and the expected post-masking output bytes for BDD assertion.
pub(super) fn masked_initialize_with_follow_up() -> Result<(Vec<u8>, Vec<u8>), serde_json::Error> {
    let mut host_stdin_bytes = initialize_frame("\n")?;
    let follow_up = initialize_frame("\n")?;
    host_stdin_bytes.extend_from_slice(&follow_up);

    let expected_initialize = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "_meta": {
                    "custom": true
                }
            },
            "clientInfo": {
                "name": "podbot-tests",
                "version": "1.0.0"
            }
        }
    });

    let mut expected = serde_json::to_vec(&expected_initialize)?;
    expected.push(b'\n');
    expected.extend_from_slice(&follow_up);

    Ok((host_stdin_bytes, expected))
}

const PARAMS_RESERVED_KEYS: &[&str] = &["clientCapabilities"];
const TOP_LEVEL_RESERVED_KEYS: &[&str] = &["jsonrpc", "id", "method", "params"];

fn json_value_strategy() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|number| Value::Number(number.into())),
        any::<String>().prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 64, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..=4).prop_map(Value::Array),
            prop::collection::btree_map(any::<String>(), inner, 0..=4)
                .prop_map(|entries| Value::Object(entries.into_iter().collect())),
        ]
    })
}

fn capability_key_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            String::from("Terminal"),
            String::from("terminal_extra"),
            String::from("FS"),
            String::from("fs_extra"),
            String::from("auth"),
            String::from("logging"),
            String::from("_meta"),
        ]),
        any::<String>().prop_filter("capability key must not be maskable", |key| {
            key != ACP_TERMINAL_CAPABILITY && key != ACP_FILE_SYSTEM_CAPABILITY
        }),
    ]
}

fn capabilities_other_map_strategy() -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::btree_map(capability_key_strategy(), json_value_strategy(), 0..=4)
        .prop_map(|entries| entries.into_iter().collect())
}

fn extra_map_strategy(
    reserved_keys: &'static [&'static str],
) -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::btree_map(
        any::<String>().prop_filter("extra field key must not be reserved", move |key| {
            !reserved_keys.contains(&key.as_str())
        }),
        json_value_strategy(),
        0..=3,
    )
    .prop_map(|entries| entries.into_iter().collect())
}

fn line_ending_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("\n"), Just("\r\n"), Just("")]
}

#[derive(Debug, Clone)]
struct MaskingCase {
    message: Value,
    id: Value,
    extra_params: Map<String, Value>,
    extra_top: Map<String, Value>,
    other_capabilities: Map<String, Value>,
    has_blocked_capability: bool,
    line_ending: &'static str,
}

fn masking_case_strategy() -> impl Strategy<Value = MaskingCase> {
    (
        (json_value_strategy(), capabilities_other_map_strategy()),
        (
            prop::option::of(json_value_strategy()),
            prop::option::of(json_value_strategy()),
        ),
        (
            extra_map_strategy(PARAMS_RESERVED_KEYS),
            extra_map_strategy(TOP_LEVEL_RESERVED_KEYS),
        ),
        line_ending_strategy(),
    )
        .prop_map(
            |((id, other_capabilities), (terminal, fs), (extra_params, extra_top), line_ending)| {
                let has_blocked_capability = terminal.is_some() || fs.is_some();
                let mut input_capabilities = other_capabilities.clone();
                if let Some(value) = terminal {
                    input_capabilities.insert(String::from(ACP_TERMINAL_CAPABILITY), value);
                }
                if let Some(value) = fs {
                    input_capabilities.insert(String::from(ACP_FILE_SYSTEM_CAPABILITY), value);
                }
                let mut params = extra_params.clone();
                params.insert(
                    String::from("clientCapabilities"),
                    Value::Object(input_capabilities),
                );
                let mut message = extra_top.clone();
                message.insert(String::from("jsonrpc"), Value::String(String::from("2.0")));
                message.insert(String::from("id"), id.clone());
                message.insert(
                    String::from("method"),
                    Value::String(String::from("initialize")),
                );
                message.insert(String::from("params"), Value::Object(params));
                MaskingCase {
                    message: Value::Object(message),
                    id,
                    extra_params,
                    extra_top,
                    other_capabilities,
                    has_blocked_capability,
                    line_ending,
                }
            },
        )
}

pub(super) fn run_reader_harness(
    input: &[u8],
    chunk_sizes: &[usize],
    capacity: usize,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(async {
        let reader = ChunkedReader::new(input, chunk_sizes.to_vec());
        let mut buffered = tokio::io::BufReader::with_capacity(capacity.max(1), reader);
        let first = read_and_mask_initial_acp_frame(&mut buffered).await?;
        let mut remainder = Vec::new();
        buffered.read_to_end(&mut remainder).await?;
        Ok((first, remainder))
    })
}

fn bounded_prefix_without_newline(input: &[u8]) -> (Vec<u8>, Vec<u8>) {
    if input.len() >= MAX_FIRST_FRAME_BYTES {
        let first = input
            .get(..MAX_FIRST_FRAME_BYTES)
            .unwrap_or_default()
            .to_vec();
        let remainder = input
            .get(MAX_FIRST_FRAME_BYTES..)
            .unwrap_or_default()
            .to_vec();
        (first, remainder)
    } else {
        (input.to_vec(), Vec::new())
    }
}

pub(super) fn reference_first_frame(input: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let scan_len = input.len().min(MAX_FIRST_FRAME_BYTES);
    let scan_slice = input.get(..scan_len).unwrap_or_default();
    scan_slice
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or_else(
            || bounded_prefix_without_newline(input),
            |newline_offset| {
                let frame_end = newline_offset.saturating_add(1);
                let frame = input.get(..frame_end).unwrap_or_default();
                let remainder = input.get(frame_end..).unwrap_or_default();
                (mask_acp_initialize_frame(frame), remainder.to_vec())
            },
        )
}

fn frame_bytes_strategy() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![
            3 => Just(b'\r'),
            3 => Just(b'\n'),
            1 => any::<u8>(),
        ],
        0..=64,
    )
}

#[path = "protocol_acp_masking_tests.rs"]
mod masking_tests;

#[path = "protocol_acp_routing_tests.rs"]
mod capability_policy_routing;

#[path = "protocol_acp_forwarding_tests.rs"]
mod forwarding_tests;

#[path = "protocol_acp_policy_integration_tests.rs"]
mod policy_integration_tests;

#[path = "protocol_acp_bdd_tests.rs"]
mod bdd_tests;

#[path = "protocol_acp_masking_property_tests.rs"]
mod masking_property_tests;

#[path = "protocol_acp_boundary_property_tests.rs"]
mod boundary_property_tests;
