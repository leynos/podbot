//! Unit tests for `CreateContainerRequest` construction and validation.

use rstest::rstest;

use super::*;

#[rstest]
#[case::keep_default(SelinuxLabelMode::KeepDefault)]
#[case::disable_for_container(SelinuxLabelMode::DisableForContainer)]
fn from_sandbox_config_passes_through_all_fields(#[case] selinux: SelinuxLabelMode) {
    let sandbox = SandboxConfig {
        privileged: true,
        mount_dev_fuse: false,
        selinux_label_mode: selinux,
    };

    let security = ContainerSecurityOptions::from_sandbox_config(&sandbox);

    assert!(security.privileged);
    assert!(!security.mount_dev_fuse);
    assert_eq!(security.selinux_label_mode, selinux);
}

#[rstest]
fn create_container_request_from_app_config_uses_image_and_security() {
    let config = AppConfig {
        image: Some(String::from("ghcr.io/example/sandbox:latest")),
        sandbox: SandboxConfig {
            privileged: true,
            mount_dev_fuse: false,
            selinux_label_mode: SelinuxLabelMode::KeepDefault,
        },
        ..AppConfig::default()
    };
    let request = CreateContainerRequest::from_app_config(&config)
        .expect("request construction from config should succeed");
    assert_eq!(request.image(), "ghcr.io/example/sandbox:latest");
    assert!(request.security().privileged);
    assert!(!request.security().mount_dev_fuse);
    assert_eq!(
        request.security().selinux_label_mode,
        SelinuxLabelMode::KeepDefault
    );
}

#[rstest]
#[case::missing_image(None)]
#[case::whitespace_only_image(Some("   "))]
fn create_container_request_from_app_config_requires_image(#[case] image: Option<&str>) {
    let config = AppConfig {
        image: image.map(String::from),
        ..AppConfig::default()
    };
    let request = CreateContainerRequest::from_app_config(&config);
    assert!(
        matches!(
            request,
            Err(PodbotError::Config(ConfigError::MissingRequired { ref field }))
                if field == "image"
        ),
        "expected missing image validation error, got: {request:?}"
    );
}

#[rstest]
fn create_container_request_from_app_config_trims_surrounding_whitespace() {
    let config = AppConfig {
        image: Some(String::from("  ghcr.io/example/sandbox:latest  ")),
        ..AppConfig::default()
    };
    let request = CreateContainerRequest::from_app_config(&config)
        .expect("request construction from config should succeed");
    assert_eq!(request.image(), "ghcr.io/example/sandbox:latest");
}

#[rstest]
#[case::relative("workspace/project")]
#[case::parent_relative("../workspace")]
fn with_working_dir_rejects_relative_paths(#[case] path: &str) {
    let request = CreateContainerRequest::new(
        "ghcr.io/example/sandbox:latest",
        ContainerSecurityOptions::default(),
    )
    .expect("request construction should succeed")
    .with_working_dir(Some(String::from(path)));

    assert!(
        matches!(
            request,
            Err(PodbotError::Config(ConfigError::InvalidValue { ref field, .. }))
                if field == "working_dir"
        ),
        "expected a working_dir validation error, got: {request:?}"
    );
}

#[rstest]
fn debug_output_redacts_environment_values() {
    let request = CreateContainerRequest::new(
        "ghcr.io/example/sandbox:latest",
        ContainerSecurityOptions::default(),
    )
    .expect("request construction should succeed")
    .with_env(Some(vec![String::from("OPENAI_API_KEY=secret-value")]));

    let rendered = format!("{request:?}");

    assert!(
        !rendered.contains("secret-value"),
        "debug output must not expose environment values: {rendered}"
    );
    assert!(
        rendered.contains("redacted"),
        "debug output should mark the env field as redacted: {rendered}"
    );
}
