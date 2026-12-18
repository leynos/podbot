//! Property-based tests for streaming ACP first-frame delimitation.
//!
//! These properties drive `read_and_mask_initial_acp_frame` over generated
//! chunk schedules and `BufReader` capacities, comparing the observable
//! output and unread suffix with a slice-based reference model. They also
//! exercise the exact `MAX_FIRST_FRAME_BYTES` boundaries for terminated and
//! unterminated frames.

use proptest::prelude::*;
use serde_json::{Map, Value};

use super::{
    capabilities_other_map_strategy, client_capabilities, initialize_frame, parse_frame_payload,
    reference_first_frame, run_reader_harness,
};
use crate::engine::connection::exec::acp_helpers::{
    ACP_FILE_SYSTEM_CAPABILITY, ACP_TERMINAL_CAPABILITY, MAX_FIRST_FRAME_BYTES,
    mask_acp_initialize_frame, split_frame_line_ending,
};
use crate::engine::connection::exec::acp_test_support::build_padded_frame_with_length;

fn chunk_schedule_strategy() -> impl Strategy<Value = Vec<usize>> {
    prop::collection::vec(1_usize..=8_192, 1..=16)
}

fn first_line_strategy() -> impl Strategy<Value = Vec<u8>> {
    let line_lengths = prop_oneof![
        0_usize..=512,
        (MAX_FIRST_FRAME_BYTES - 64)..=(MAX_FIRST_FRAME_BYTES + 64),
    ];
    (line_lengths, prop::collection::vec(any::<u8>(), 1..=16)).prop_map(
        |(target_length, pattern)| {
            let cleaned: Vec<u8> = pattern
                .into_iter()
                .map(|byte| if byte == b'\n' { b'_' } else { byte })
                .collect();
            cleaned
                .iter()
                .copied()
                .cycle()
                .take(target_length)
                .collect()
        },
    )
}

fn terminator_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just(""), Just("\n"), Just("\r\n")]
}

#[derive(Debug, Clone)]
struct DelimitationCase {
    first_line: Vec<u8>,
    terminator: &'static str,
    suffix_prefix: Vec<u8>,
    include_second_frame: bool,
    suffix_tail: Vec<u8>,
    chunk_sizes: Vec<usize>,
    capacity: usize,
}

fn delimitation_case_strategy() -> impl Strategy<Value = DelimitationCase> {
    (
        (first_line_strategy(), terminator_strategy()),
        (
            prop::collection::vec(any::<u8>(), 0..=128),
            any::<bool>(),
            prop::collection::vec(any::<u8>(), 0..=128),
        ),
        (chunk_schedule_strategy(), 1_usize..=1_024),
    )
        .prop_map(
            |(
                (first_line, terminator),
                (suffix_prefix, include_second_frame, suffix_tail),
                (chunk_sizes, capacity),
            )| {
                DelimitationCase {
                    first_line,
                    terminator,
                    suffix_prefix,
                    include_second_frame,
                    suffix_tail,
                    chunk_sizes,
                    capacity,
                }
            },
        )
}

proptest! {
    // Multi-kilobyte frames and a Tokio runtime per case make the default
    // 256 cases noticeably slower, so this block uses 32 cases.
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn first_frame_delimitation_matches_reference_across_chunk_schedules(
        case in delimitation_case_strategy(),
    ) {
        let second_frame = initialize_frame("\n")
            .map_err(|error| TestCaseError::fail(error.to_string()))?;
        let mut input = Vec::new();
        input.extend_from_slice(&case.first_line);
        input.extend_from_slice(case.terminator.as_bytes());
        input.extend_from_slice(&case.suffix_prefix);
        let second_frame_offset = input.len();
        if case.include_second_frame {
            input.extend_from_slice(&second_frame);
        }
        input.extend_from_slice(&case.suffix_tail);

        let (expected_output, expected_remainder) = reference_first_frame(&input);
        let (output, remainder) = run_reader_harness(&input, &case.chunk_sizes, case.capacity)
            .map_err(|error| TestCaseError::fail(format!("reader harness failed: {error}")))?;
        prop_assert_eq!(
            &output,
            &expected_output,
            "first frame should match the reference model"
        );
        prop_assert_eq!(
            &remainder,
            &expected_remainder,
            "unread suffix should match the reference model"
        );
        if case.include_second_frame {
            let boundary = input.len().saturating_sub(remainder.len());
            if boundary <= second_frame_offset {
                prop_assert!(
                    remainder
                        .windows(second_frame.len())
                        .any(|window| window == second_frame.as_slice()),
                    "a second initialize frame in the suffix should remain unchanged in the remainder"
                );
            }
        }

        let single_chunk_size = input.len().max(1);
        let (single_output, single_remainder) =
            run_reader_harness(&input, &[single_chunk_size], case.capacity)
                .map_err(|error| TestCaseError::fail(format!("single-chunk harness failed: {error}")))?;
        prop_assert_eq!(
            output,
            single_output,
            "generated chunk schedule should match single-chunk forwarding"
        );
        prop_assert_eq!(
            remainder,
            single_remainder,
            "generated chunk schedule should leave the same remainder as single-chunk forwarding"
        );
    }
}

fn boundary_target_strategy() -> impl Strategy<Value = usize> {
    prop_oneof![
        Just(MAX_FIRST_FRAME_BYTES - 1),
        Just(MAX_FIRST_FRAME_BYTES),
        Just(MAX_FIRST_FRAME_BYTES + 1),
    ]
}

fn terminated_ending_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("\n"), Just("\r\n")]
}

#[derive(Debug, Clone)]
struct ExactBoundaryCase {
    target: usize,
    ending: &'static str,
    other_capabilities: Map<String, Value>,
    suffix: Vec<u8>,
    chunk_sizes: Vec<usize>,
    capacity: usize,
}

fn exact_boundary_case_strategy() -> impl Strategy<Value = ExactBoundaryCase> {
    (
        (boundary_target_strategy(), terminated_ending_strategy()),
        (
            capabilities_other_map_strategy(),
            prop::collection::vec(any::<u8>(), 0..=128),
        ),
        (chunk_schedule_strategy(), 1_usize..=1_024),
    )
        .prop_map(
            |((target, ending), (other_capabilities, suffix), (chunk_sizes, capacity))| {
                ExactBoundaryCase {
                    target,
                    ending,
                    other_capabilities,
                    suffix,
                    chunk_sizes,
                    capacity,
                }
            },
        )
}

fn assert_masked_terminated_frame(
    output: &[u8],
    frame: &[u8],
    remainder: &[u8],
    case: &ExactBoundaryCase,
) -> Result<(), TestCaseError> {
    let expected_masked = mask_acp_initialize_frame(frame);
    prop_assert_eq!(
        output,
        expected_masked.as_slice(),
        "terminated frame within the limit should be masked"
    );
    let (_, output_ending) = split_frame_line_ending(output);
    prop_assert_eq!(
        output_ending,
        case.ending.as_bytes(),
        "masked frame should preserve its line ending"
    );
    let message = parse_frame_payload(output).map_err(|error| {
        TestCaseError::fail(format!("masked frame should be valid JSON: {error}"))
    })?;
    if let Some(capabilities) = client_capabilities(&message) {
        prop_assert!(
            !capabilities.contains_key(ACP_TERMINAL_CAPABILITY),
            "terminal capability should be removed at the boundary"
        );
        prop_assert!(
            !capabilities.contains_key(ACP_FILE_SYSTEM_CAPABILITY),
            "fs capability should be removed at the boundary"
        );
    }
    prop_assert_eq!(
        remainder,
        case.suffix.as_slice(),
        "terminated frame should leave only the suffix unread"
    );
    Ok(())
}

proptest! {
    // Large boundary frames and Tokio runtimes are more expensive than the
    // pure-function properties, so use 32 cases for this block.
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn terminated_initialize_frames_respect_maximum_boundary_variants(
        case in exact_boundary_case_strategy(),
    ) {
        let frame = build_padded_frame_with_length(
            &case.other_capabilities,
            case.target,
            case.ending.as_bytes(),
        )?;
        let mut input = frame.clone();
        input.extend_from_slice(&case.suffix);
        let (output, remainder) = run_reader_harness(&input, &case.chunk_sizes, case.capacity)
            .map_err(|error| TestCaseError::fail(format!("reader harness failed: {error}")))?;
        let (expected_output, expected_remainder) = reference_first_frame(&input);
        prop_assert_eq!(&output, &expected_output, "output should match the reference model");
        prop_assert_eq!(&remainder, &expected_remainder, "remainder should match the reference model");

        if case.target <= MAX_FIRST_FRAME_BYTES {
            assert_masked_terminated_frame(&output, &frame, &remainder, &case)?;
        } else {
            let expected_prefix = input
                .get(..MAX_FIRST_FRAME_BYTES)
                .ok_or_else(|| TestCaseError::fail("input should cover the maximum prefix"))?;
            prop_assert_eq!(
                &output,
                expected_prefix,
                "MAX+1 frame should forward the first MAX bytes unchanged"
            );
            let frame_rest = frame
                .get(MAX_FIRST_FRAME_BYTES..)
                .ok_or_else(|| TestCaseError::fail("oversized frame should extend past MAX"))?;
            let mut oversized_remainder = frame_rest.to_vec();
            oversized_remainder.extend_from_slice(&case.suffix);
            prop_assert_eq!(
                &remainder,
                oversized_remainder.as_slice(),
                "remainder should contain the rest of the frame plus the suffix"
            );
            let prefix_message: Value = serde_json::from_slice(&output)
                .map_err(|error| TestCaseError::fail(format!("prefix should remain valid JSON: {error}")))?;
            let capabilities = client_capabilities(&prefix_message)
                .ok_or_else(|| TestCaseError::fail("unmasked prefix should retain clientCapabilities"))?;
            prop_assert!(
                capabilities.contains_key(ACP_TERMINAL_CAPABILITY),
                "oversized prefix should retain the blocked terminal key"
            );
            prop_assert!(
                capabilities.contains_key(ACP_FILE_SYSTEM_CAPABILITY),
                "oversized prefix should retain the blocked fs key"
            );
            if case.ending == "\r\n" {
                prop_assert!(
                    output.ends_with(b"\r"),
                    "CRLF prefix at MAX+1 should end with carriage return"
                );
                prop_assert!(
                    remainder.starts_with(b"\n"),
                    "CRLF remainder at MAX+1 should start with line feed"
                );
            }
        }
    }
}

#[derive(Debug, Clone)]
struct UnterminatedCase {
    target: usize,
    other_capabilities: Map<String, Value>,
    suffix: Vec<u8>,
    chunk_sizes: Vec<usize>,
    capacity: usize,
}

fn unterminated_case_strategy() -> impl Strategy<Value = UnterminatedCase> {
    (
        (
            boundary_target_strategy(),
            capabilities_other_map_strategy(),
        ),
        (
            prop::collection::vec(any::<u8>(), 0..=128),
            chunk_schedule_strategy(),
        ),
        1_usize..=1_024,
    )
        .prop_map(
            |((target, other_capabilities), (suffix, chunk_sizes), capacity)| UnterminatedCase {
                target,
                other_capabilities,
                suffix: if target < MAX_FIRST_FRAME_BYTES {
                    Vec::new()
                } else {
                    suffix
                },
                chunk_sizes,
                capacity,
            },
        )
}

proptest! {
    // Unterminated MAX-sized fixtures and Tokio runtimes make the default
    // 256 cases slow, so this block uses 32 cases.
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn unterminated_initialize_frames_respect_maximum_boundary_variants(
        case in unterminated_case_strategy(),
    ) {
        let frame = build_padded_frame_with_length(
            &case.other_capabilities,
            case.target,
            b"",
        )?;
        prop_assert!(
            !frame.contains(&b'\n'),
            "unterminated initialize fixture should not contain a raw newline"
        );
        let mut input = frame.clone();
        input.extend_from_slice(&case.suffix);
        let (output, remainder) = run_reader_harness(&input, &case.chunk_sizes, case.capacity)
            .map_err(|error| TestCaseError::fail(format!("reader harness failed: {error}")))?;
        let (expected_output, expected_remainder) = reference_first_frame(&input);
        prop_assert_eq!(&output, &expected_output, "output should match the reference model");
        prop_assert_eq!(&remainder, &expected_remainder, "remainder should match the reference model");

        if case.target < MAX_FIRST_FRAME_BYTES {
            prop_assert_eq!(
                &output,
                &frame,
                "unterminated frame below MAX should be forwarded unchanged"
            );
            prop_assert!(
                remainder.is_empty(),
                "unterminated frame below MAX should leave no remainder"
            );
        } else {
            let prefix = input
                .get(..MAX_FIRST_FRAME_BYTES)
                .ok_or_else(|| TestCaseError::fail("input should cover the maximum prefix"))?;
            let rest = input
                .get(MAX_FIRST_FRAME_BYTES..)
                .ok_or_else(|| TestCaseError::fail("input should extend past the maximum prefix"))?;
            prop_assert_eq!(
                &output,
                prefix,
                "unterminated frame at or above MAX should forward exactly the first MAX bytes"
            );
            prop_assert_eq!(
                &remainder,
                rest,
                "bytes beyond MAX should remain in the unread suffix"
            );
        }
    }
}
