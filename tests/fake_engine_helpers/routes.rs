//! Docker API endpoint dispatch for the fake engine.
//!
//! `respond` maps one recorded request to the reply the Docker client expects
//! for the endpoints the orchestration commands call. Container- and
//! exec-specific reply construction is kept in named helpers so each branch
//! stays simple.

use bollard::models::ExecInspectResponse;
use serde_json::json;

use super::http::{HttpReply, Response};
use super::{ExecState, SharedState};

/// Record `request`, then build the reply for it.
pub(super) fn respond(
    state: &mut SharedState,
    method: &str,
    target: &str,
    body: &[u8],
) -> Response {
    state.requests.push(super::RecordedRequest {
        method: String::from(method),
        target: String::from(target),
    });
    let path = target.split('?').next().unwrap_or(target);
    let path_segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let segments = without_version_prefix(path_segments);
    match (method, segments.as_slice()) {
        ("GET", ["_ping"]) => Response::Http(HttpReply::text("200 OK", "OK")),
        ("GET", ["version"]) => {
            Response::Http(HttpReply::json("200 OK", &json!({ "ApiVersion": "1.47" })))
        }
        ("GET", ["containers", "json"]) => {
            Response::Http(HttpReply::json("200 OK", &state.config.list))
        }
        ("POST", ["containers", "create"]) => Response::Http(HttpReply::json(
            "201 Created",
            &json!({ "Id": state.config.created_id, "Warnings": null }),
        )),
        ("GET", ["containers", id, "json"]) => inspect_container(state, id),
        ("POST", ["containers", _id, "start"]) => {
            Response::Http(HttpReply::empty("204 No Content"))
        }
        ("POST", ["containers", _id, "stop"]) => Response::Http(HttpReply::empty("204 No Content")),
        ("DELETE", ["containers", _id]) => Response::Http(HttpReply::empty("204 No Content")),
        ("POST", ["containers", _id, "exec"]) => create_exec(state, body),
        ("POST", ["exec", _id, "start"]) => start_exec(state, body),
        ("GET", ["exec", id, "json"]) => inspect_exec(state, id),
        ("POST", ["exec", _id, "resize"]) => Response::Http(HttpReply::empty("200 OK")),
        _ => Response::Http(HttpReply::error("404 Not Found", "unknown endpoint")),
    }
}

/// Reply with the configured inspection for `id`, or 404.
fn inspect_container(state: &SharedState, id: &str) -> Response {
    state.config.inspections.get(id).map_or_else(
        || Response::Http(HttpReply::error("404 Not Found", "no such container")),
        |inspection| Response::Http(HttpReply::json("200 OK", inspection)),
    )
}

/// Allocate an exec identifier and remember whether it is the agent session.
fn create_exec(state: &mut SharedState, body: &[u8]) -> Response {
    state.next_exec = state.next_exec.saturating_add(1);
    let exec_id = format!("exec-{}", state.next_exec);
    let is_agent = create_exec_is_agent(body);
    state
        .execs
        .insert(exec_id.clone(), ExecState { agent: is_agent });
    Response::Http(HttpReply::json("201 Created", &json!({ "Id": exec_id })))
}

/// Reply to an exec start: detached commands get 204, attached ones upgrade.
fn start_exec(state: &SharedState, body: &[u8]) -> Response {
    if start_exec_is_detached(body) {
        Response::Http(HttpReply::empty("204 No Content"))
    } else {
        Response::Upgrade(state.config.agent_output.clone())
    }
}

/// Reply with the configured exit code for the recorded exec.
fn inspect_exec(state: &SharedState, id: &str) -> Response {
    let exit_code = exit_code_for(state, id);
    let response = ExecInspectResponse {
        id: Some(String::from(id)),
        running: Some(false),
        exit_code: Some(exit_code),
        ..ExecInspectResponse::default()
    };
    Response::Http(HttpReply::json("200 OK", &response))
}

/// Return the configured agent exit code for the agent exec, zero otherwise.
fn exit_code_for(state: &SharedState, id: &str) -> i64 {
    let is_agent = state.execs.get(id).is_some_and(|exec| exec.agent);
    if is_agent {
        state.config.agent_exit_code
    } else {
        0
    }
}

fn without_version_prefix(segments: Vec<&str>) -> Vec<&str> {
    let is_version = segments.first().is_some_and(|first| {
        first.starts_with('v')
            && first
                .get(1..)
                .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
    });
    if is_version {
        segments.into_iter().skip(1).collect()
    } else {
        segments
    }
}

fn create_exec_is_agent(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("Tty").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

fn start_exec_is_detached(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("Detach").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}
