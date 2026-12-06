//! Pure Docker-compatible socket selection for integration-test fixtures.
//!
//! Callers supply the configured host, the runtime directory, and a socket
//! availability predicate, so the policy is testable without the process
//! environment or the filesystem. The end-to-end repository-cloning suite uses
//! it at its composition boundary and supplies the result to `testcontainers`
//! through `Command::env` in a child process.

use std::path::{Path, PathBuf};

/// Select a Docker-compatible endpoint from explicit inputs.
///
/// Precedence: a non-empty configured host, then `/var/run/docker.sock`, then
/// `<runtime_dir>/podman/podman.sock`. `socket_exists` is injected so tests can
/// describe availability without touching the filesystem.
///
/// # Errors
///
/// Returns an actionable message when no configured host and no available
/// socket can be found.
pub fn select_docker_host(
    configured_host: Option<&str>,
    runtime_dir: Option<&str>,
    mut socket_exists: impl FnMut(&Path) -> bool,
) -> Result<String, String> {
    if let Some(host) = configured_host.filter(|host| !host.is_empty()) {
        return Ok(host.to_owned());
    }

    let mut candidates = vec![PathBuf::from("/var/run/docker.sock")];
    if let Some(dir) = runtime_dir.filter(|dir| !dir.is_empty()) {
        candidates.push(PathBuf::from(dir).join("podman/podman.sock"));
    }

    candidates
        .into_iter()
        .find(|path| socket_exists(path))
        .map(|path| format!("unix://{}", path.display()))
        .ok_or_else(|| {
            String::from(
                "no Docker- or Podman-compatible socket found; \
                 set DOCKER_HOST to use the e2e tests",
            )
        })
}

#[cfg(test)]
mod tests {
    //! Unit tests for the pure socket-selection policy.

    use rstest::rstest;

    use super::*;

    fn select(
        configured_host: Option<&str>,
        runtime_dir: Option<&str>,
        available: &[&str],
    ) -> Result<String, String> {
        select_docker_host(configured_host, runtime_dir, |path| {
            available
                .iter()
                .any(|candidate| Path::new(candidate) == path)
        })
    }

    #[rstest]
    #[case::configured_host(
        Some("tcp://docker.example:2375"),
        Some("/run/user/1000"),
        &["/var/run/docker.sock", "/run/user/1000/podman/podman.sock"],
        "tcp://docker.example:2375"
    )]
    #[case::empty_host_falls_back(
        Some(""),
        None,
        &["/var/run/docker.sock"],
        "unix:///var/run/docker.sock"
    )]
    #[case::default_socket_precedes_runtime_dir(
        None,
        Some("/run/user/1000"),
        &["/var/run/docker.sock", "/run/user/1000/podman/podman.sock"],
        "unix:///var/run/docker.sock"
    )]
    #[case::runtime_dir_podman_socket(
        None,
        Some("/run/user/1000"),
        &["/run/user/1000/podman/podman.sock"],
        "unix:///run/user/1000/podman/podman.sock"
    )]
    fn policy_selects_the_expected_endpoint(
        #[case] configured_host: Option<&str>,
        #[case] runtime_dir: Option<&str>,
        #[case] available: &[&str],
        #[case] expected: &str,
    ) {
        let endpoint =
            select(configured_host, runtime_dir, available).expect("the policy should select");

        assert_eq!(endpoint, expected);
    }

    #[test]
    fn missing_sockets_are_reported_actionably() {
        let error = select(None, None, &[]).expect_err("no socket should be available");

        assert!(
            error.contains("no Docker- or Podman-compatible socket found"),
            "unexpected error: {error}"
        );
    }
}
