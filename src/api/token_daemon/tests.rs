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
    inspect_with_mounts(name, managed, Some(token_mount()))
}

fn token_mount() -> Vec<bollard::models::MountPoint> {
    vec![bollard::models::MountPoint {
        source: Some(String::from("/run/user/1000/podbot/session-1")),
        destination: Some(String::from(crate::github::CONTAINER_TOKEN_DIR)),
        ..bollard::models::MountPoint::default()
    }]
}

/// A managed container whose token-path mount is writable and points at a
/// valid-looking direct child, i.e. a host workspace masquerading as a store.
fn writable_token_mount(source: &str) -> bollard::models::ContainerInspectResponse {
    let mut response = inspect_with_mounts("/podbot-session", true, None);
    response.mounts = Some(vec![bollard::models::MountPoint {
        source: Some(String::from(source)),
        destination: Some(String::from(crate::github::CONTAINER_TOKEN_DIR)),
        rw: Some(true),
        ..bollard::models::MountPoint::default()
    }]);
    response
}

fn inspect_with_mounts(
    name: &str,
    managed: bool,
    mounts: Option<Vec<bollard::models::MountPoint>>,
) -> bollard::models::ContainerInspectResponse {
    bollard::models::ContainerInspectResponse {
        id: Some(String::from("engine-id")),
        name: Some(String::from(name)),
        config: Some(bollard::models::ContainerConfig {
            labels: managed.then(managed_labels),
            ..bollard::models::ContainerConfig::default()
        }),
        mounts,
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

    let target = resolve_target(&client, runtime.handle(), "engine-id")
        .expect("managed container should resolve");

    assert_eq!(
        target.session_dir.as_str(),
        "/run/user/1000/podbot/session-1",
        "the mount source is the authoritative store"
    );
    assert_eq!(target.container, "engine-id");
}

#[rstest]
fn unmanaged_containers_are_refused(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response("/other", false)) }));

    let result = resolve_target(&client, runtime.handle(), "engine-id");

    assert!(
        matches!(
            result,
            Err(PodbotError::Container(ContainerError::NotManaged { .. }))
        ),
        "expected NotManaged, got {result:?}"
    );
}

#[rstest]
fn containers_without_the_token_mount_are_refused(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_with_mounts("/podbot-session", true, None)) }));

    let result = resolve_target(&client, runtime.handle(), "engine-id");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "container.token_mount"
        ),
        "expected a token-mount rejection, got {result:?}"
    );
}

#[rstest]
fn container_existence_drives_the_refresh_loop(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client
        .expect_inspect_container()
        .returning(|_| Box::pin(async { Ok(inspect_response("/podbot-session", true)) }));
    assert!(container_exists(&client, runtime.handle(), "engine-id"));

    let mut gone = MockLifecycleClient::new();
    gone.expect_inspect_container()
        .returning(|_| Box::pin(async { Err(server_error(404)) }));
    assert!(!container_exists(&gone, runtime.handle(), "engine-id"));
}

#[derive(Clone, Copy, Debug)]
enum CleanupCase {
    ContainerGone,
    ContainerPresent,
    InspectFails,
}

#[rstest]
#[case::container_gone(CleanupCase::ContainerGone)]
#[case::container_present(CleanupCase::ContainerPresent)]
#[case::inspect_fails(CleanupCase::InspectFails)]
fn cleanup_follows_the_container_state(
    runtime: tokio::runtime::Runtime,
    store: (TempDir, TokenStore),
    #[case] case: CleanupCase,
) {
    let (_runtime_dir, token_store) = store;
    token_store
        .write_token("token")
        .expect("token should be written");
    let target = DaemonTarget {
        session_dir: token_store.session_dir().to_owned(),
        container: String::from("engine-id"),
    };
    let mut client = MockLifecycleClient::new();
    match case {
        CleanupCase::ContainerGone => client
            .expect_inspect_container()
            .returning(|_| Box::pin(async { Err(server_error(404)) })),
        CleanupCase::ContainerPresent => client
            .expect_inspect_container()
            .returning(|_| Box::pin(async { Ok(inspect_response("/podbot-session", true)) })),
        CleanupCase::InspectFails => client
            .expect_inspect_container()
            .returning(|_| Box::pin(async { Err(bollard::errors::Error::RequestTimeoutError) })),
    };

    cleanup_if_session_ended(&client, runtime.handle(), &target, &token_store)
        .expect("cleanup should not fail for this case");

    let store_should_remain = !matches!(case, CleanupCase::ContainerGone);
    assert_eq!(
        token_store.token_path().exists(),
        store_should_remain,
        "unexpected store state for {case:?}"
    );
}

#[rstest]
fn a_renamed_container_still_resolves_its_mount_source(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client.expect_inspect_container().returning(|_| {
        Box::pin(async {
            let mut response = inspect_response("/renamed-after-start", true);
            response.id = Some(String::from("immutable-id"));
            Ok(response)
        })
    });

    let target = resolve_target(&client, runtime.handle(), "engine-id")
        .expect("a managed container with the token mount should resolve");

    assert_eq!(
        target.session_dir.as_str(),
        "/run/user/1000/podbot/session-1",
        "the mount source, not the current name, keys the store"
    );
    assert_eq!(
        target.container, "immutable-id",
        "liveness checks use the immutable identifier"
    );
}

#[rstest]
fn a_writable_token_mount_is_rejected(runtime: tokio::runtime::Runtime) {
    let mut client = MockLifecycleClient::new();
    client.expect_inspect_container().returning(|_| {
        Box::pin(async { Ok(writable_token_mount("/run/user/1000/podbot/session-1")) })
    });

    let result = resolve_target(&client, runtime.handle(), "engine-id");

    assert!(
        matches!(
            result,
            Err(PodbotError::Config(ConfigError::InvalidValue { ref field, .. }))
                if field == "container.token_mount"
        ),
        "a writable workspace at the token path must be refused, got {result:?}"
    );
}
