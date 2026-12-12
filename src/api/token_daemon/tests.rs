//! Unit tests for token-daemon orchestration helpers.

use std::path::PathBuf;

use camino::Utf8PathBuf;
use mockall::mock;
use rstest::{fixture, rstest};
use tempfile::TempDir;

use super::*;
use crate::config::{GitHubConfig, SandboxConfig};
use crate::error::GitHubError;

#[test]
fn blank_container_id_is_rejected() {
    let result = validate_container_id("   ");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "container_id"
        ),
        "expected container_id rejection, got {result:?}"
    );
}

#[test]
fn complete_credentials_are_extracted() {
    let config = AppConfig {
        github: GitHubConfig {
            app_id: Some(1),
            installation_id: Some(2),
            private_key_path: Some(Utf8PathBuf::from("/keys/app.pem")),
        },
        sandbox: SandboxConfig::default(),
        ..AppConfig::default()
    };

    let (app_id, installation_id, path) =
        github_credentials(&config).expect("complete credentials should resolve");

    assert_eq!(app_id, 1);
    assert_eq!(installation_id, 2);
    assert_eq!(path.as_str(), "/keys/app.pem");
}

#[rstest]
#[case::missing_app_id(None, Some(2), Some("/keys/app.pem"), "github.app_id")]
#[case::missing_installation_id(Some(1), None, Some("/keys/app.pem"), "github.installation_id")]
#[case::missing_private_key(Some(1), Some(2), None, "github.private_key_path")]
fn incomplete_credentials_are_rejected(
    #[case] app_id: Option<u64>,
    #[case] installation_id: Option<u64>,
    #[case] private_key_path: Option<&str>,
    #[case] expected_field: &str,
) {
    let config = AppConfig {
        github: GitHubConfig {
            app_id,
            installation_id,
            private_key_path: private_key_path.map(Utf8PathBuf::from),
        },
        sandbox: SandboxConfig::default(),
        ..AppConfig::default()
    };

    let result = github_credentials(&config);

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == expected_field
        ),
        "expected a missing {expected_field} error, got {result:?}"
    );
}

#[test]
fn daemon_success_requires_cleanup_success() {
    let outcome =
        finish_with_cleanup(Ok(()), Ok(())).expect("successful daemon and cleanup should succeed");
    assert_eq!(outcome, CommandOutcome::Success);

    let cleanup_error = PodbotError::from(GitHubError::TokenStoreCleanupFailed {
        path: PathBuf::from("/run/user/1000/podbot/session"),
        message: String::from("permission denied"),
    });
    let result = finish_with_cleanup(Ok(()), Err(cleanup_error));

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(
                GitHubError::TokenStoreCleanupFailed { .. }
            ))
        ),
        "cleanup failure should surface, got {result:?}"
    );
}

#[test]
fn daemon_failure_is_preserved_when_cleanup_also_fails() {
    let daemon_error = PodbotError::from(GitHubError::DaemonFailed {
        message: String::from("out of retries"),
    });
    let cleanup_error = PodbotError::from(GitHubError::TokenStoreCleanupFailed {
        path: PathBuf::from("/run/user/1000/podbot/session"),
        message: String::from("permission denied"),
    });

    let result = finish_with_cleanup(Err(daemon_error), Err(cleanup_error));

    assert!(
        matches!(
            result,
            Err(PodbotError::GitHub(GitHubError::DaemonFailed { .. }))
        ),
        "daemon failure should take precedence, got {result:?}"
    );
}

mock! {
    LifecycleClient {}
    impl crate::engine::ContainerLifecycleClient for LifecycleClient {
        fn start_container(&self, container_id: &str) -> crate::engine::StartContainerFuture<'_>;
        fn stop_container(
            &self,
            container_id: &str,
            grace_seconds: i32,
        ) -> crate::engine::StopContainerFuture<'_>;
        fn remove_container(
            &self,
            container_id: &str,
            force: bool,
        ) -> crate::engine::RemoveContainerFuture<'_>;
        fn inspect_container(
            &self,
            container_id: &str,
        ) -> crate::engine::InspectContainerFuture<'_>;
        fn list_containers(
            &self,
            label_filter: &str,
        ) -> crate::engine::ListContainersFuture<'_>;
    }
}

#[fixture]
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime should build")
}

#[fixture]
fn store() -> (TempDir, TokenStore) {
    let runtime_dir = tempfile::tempdir().expect("temporary runtime directory should be created");
    let path = camino::Utf8Path::from_path(runtime_dir.path()).expect("temp path should be UTF-8");
    let store = TokenStore::new(path, "session-1").expect("token store should be created");
    (runtime_dir, store)
}

fn server_error(status_code: u16) -> bollard::errors::Error {
    bollard::errors::Error::DockerResponseServerError {
        status_code,
        message: String::from("engine rejected request"),
    }
}

fn managed_labels() -> std::collections::HashMap<String, String> {
    std::collections::HashMap::from([(
        String::from(crate::engine::MANAGED_LABEL_KEY),
        String::from(crate::engine::MANAGED_LABEL_VALUE),
    )])
}

fn inspect_response(name: &str, managed: bool) -> bollard::models::ContainerInspectResponse {
    bollard::models::ContainerInspectResponse {
        id: Some(String::from("engine-id")),
        name: Some(String::from(name)),
        config: Some(bollard::models::ContainerConfig {
            labels: managed.then(managed_labels),
            ..bollard::models::ContainerConfig::default()
        }),
        ..bollard::models::ContainerInspectResponse::default()
    }
}

#[rstest]
fn session_key_prefers_the_container_name(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .times(1)
        .returning(|_| Box::pin(async { Ok(inspect_response("/podbot-session", true)) }));

    let key = resolve_session_key(&client, runtime.handle(), "engine-id")
        .expect("managed container should resolve");

    assert_eq!(key, "podbot-session");
}

#[rstest]
fn unmanaged_containers_are_refused(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response("/other", false)) }));

    let result = resolve_session_key(&client, runtime.handle(), "engine-id");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::NotManaged { .. }))
        ),
        "expected NotManaged, got {result:?}"
    );
}

#[rstest]
fn cleanup_runs_when_the_container_is_gone(
    runtime: tokio::runtime::Runtime,
    store: (TempDir, TokenStore),
) {
    let (_runtime_dir, store) = store;
    store.write_token("token").expect("token should be written");
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Err(server_error(404)) }));

    cleanup_if_session_ended(&client, runtime.handle(), "engine-id", &store)
        .expect("cleanup should succeed");

    assert!(!store.session_dir().exists(), "store should be removed");
}

#[rstest]
fn cleanup_keeps_the_store_while_the_container_exists(
    runtime: tokio::runtime::Runtime,
    store: (TempDir, TokenStore),
) {
    let (_runtime_dir, store) = store;
    store.write_token("token").expect("token should be written");
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response("/podbot-session", true)) }));

    cleanup_if_session_ended(&client, runtime.handle(), "engine-id", &store)
        .expect("cleanup should succeed");

    assert!(
        store.token_path().exists(),
        "a live session keeps its mounted token"
    );
}

#[rstest]
fn cleanup_is_skipped_when_the_container_cannot_be_checked(
    runtime: tokio::runtime::Runtime,
    store: (TempDir, TokenStore),
) {
    let (_runtime_dir, store) = store;
    store.write_token("token").expect("token should be written");
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Err(bollard::errors::Error::RequestTimeoutError) }));

    cleanup_if_session_ended(&client, runtime.handle(), "engine-id", &store)
        .expect("an unknown container state should not fail the daemon");

    assert!(
        store.token_path().exists(),
        "the store should be left alone"
    );
}
