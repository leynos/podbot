//! Internal exec-session options for protocol and test seams.

use super::cancel::CancelToken;
use super::protocol::ProtocolSessionOptions;
#[cfg(feature = "internal")]
use super::runtime_helpers::block_on_runtime;
#[cfg(feature = "internal")]
use super::{ContainerExecClient, EngineConnector, ExecRequest, ExecResult};
#[cfg(feature = "internal")]
use crate::error::PodbotError;

#[cfg(feature = "internal")]
impl EngineConnector {
    /// Execute a command without reading the process's stdin.
    ///
    /// With host stdin disabled, attached and protocol sessions read an empty
    /// reader instead of the process's stdin, so in-process integration tests
    /// neither consume the harness's stdin nor set an environment variable.
    /// This hidden seam is for those tests.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`EngineConnector::exec_async`].
    #[doc(hidden)]
    pub fn exec_without_host_stdin<C: ContainerExecClient + Sync>(
        runtime: &tokio::runtime::Handle,
        client: &C,
        request: &ExecRequest,
    ) -> Result<ExecResult, PodbotError> {
        let options = ExecSessionOptions::new().with_host_stdin_disabled(true);
        block_on_runtime(runtime, async {
            Self::exec_async_with_options(client, request, options).await
        })
    }
}

/// Capability-enforcement policy for Agentic Control Protocol (ACP) hosting.
///
/// `Disabled` is the default and matches the original
/// [`super::ExecMode::Protocol`] contract: a byte-transparent stdin/stdout
/// proxy. `MaskOnly` rewrites the first ACP `initialize` frame to strip
/// `terminal/*` and `fs/*` capability advertisements but otherwise forwards
/// every later frame unchanged. `MaskAndDeny` additionally enforces a
/// runtime denylist on agent-emitted JSON-RPC frames, refusing
/// `terminal/*` and `fs/*` requests with a synthesized JSON-RPC error
/// response and recording each denial on stderr.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ExecSessionOptions {
    /// When `true`, protocol-mode sessions replace host stdin with a held-open
    /// no-op reader so that the process's inherited stdin is not forwarded.
    disable_protocol_stdin_forwarding: bool,
    /// The `capability_policy` mode for ACP sessions: `Disabled` leaves the
    /// initial `initialize` frame unchanged, `MaskOnly` strips `terminal` and
    /// `fs` capabilities before forwarding it, and `MaskAndDeny` also denies
    /// later requests that try to use those capabilities.
    capability_policy: CapabilityPolicy,
    /// When `true`, attached sessions use an empty host stdin reader instead of
    /// the process's real stdin. In-process integration tests set this through
    /// the options rather than mutating the process environment.
    disable_host_stdin: bool,
    /// Optional cancellation shared with an attached session, so a caller can
    /// stop it without waiting for the container to die.
    cancel: Option<CancelToken>,
}

impl ExecSessionOptions {
    /// Create default exec-session options with production behaviour.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            disable_protocol_stdin_forwarding: false,
            capability_policy: CapabilityPolicy::Disabled,
            disable_host_stdin: false,
            cancel: None,
        }
    }

    /// Attach a cancellation token that stops an attached session when it
    /// fires.
    #[cfg(any(feature = "internal", feature = "experimental", test))]
    #[must_use]
    pub fn with_cancel_token(mut self, cancel: Option<CancelToken>) -> Self {
        self.cancel = cancel;
        self
    }

    /// Return the cancellation token, if one was attached.
    #[must_use]
    pub fn cancel_token(&self) -> Option<CancelToken> {
        self.cancel.clone()
    }

    /// Resolve session options at the engine composition boundary.
    ///
    /// The integration-test stdin override is resolved exactly once here, then
    /// carried explicitly through attached and protocol sessions. Host-IO
    /// helpers never read the ambient environment themselves.
    #[cfg(not(test))]
    #[must_use]
    pub(super) fn from_composition() -> Self {
        Self::from_composition_with_env(&mockable::DefaultEnv)
    }

    /// Resolve test-build session options, which ignore the ambient override.
    ///
    /// The test-only empty reader already protects unit tests, so a developer
    /// shell variable cannot change their behaviour.
    #[cfg(test)]
    #[must_use]
    pub(super) const fn from_composition() -> Self {
        Self::new()
    }

    /// Resolve session options from an injected environment reader.
    #[must_use]
    fn from_composition_with_env<E: mockable::Env>(env: &E) -> Self {
        let disabled = super::host_io::stdin_forwarding_disabled_with_env(env);
        Self::new().with_host_stdin_policy(disabled)
    }

    /// Set the attached and protocol host-stdin policies together.
    const fn with_host_stdin_policy(mut self, disabled: bool) -> Self {
        self.disable_host_stdin = disabled;
        self.disable_protocol_stdin_forwarding = disabled;
        self
    }

    /// Replace host stdin with an empty reader in attached and protocol
    /// sessions.
    #[cfg(feature = "internal")]
    #[must_use]
    pub const fn with_host_stdin_disabled(self, disable: bool) -> Self {
        self.with_host_stdin_policy(disable)
    }

    /// Report whether attached sessions must not read the process's stdin.
    #[must_use]
    pub const fn host_stdin_disabled(&self) -> bool {
        self.disable_host_stdin
    }

    /// Disable protocol stdin forwarding for tests that must avoid inherited
    /// process stdin.
    #[cfg(test)]
    #[must_use]
    pub const fn with_protocol_stdin_forwarding_disabled(mut self, disable: bool) -> Self {
        self.disable_protocol_stdin_forwarding = disable;
        self
    }

    /// Select the [`CapabilityPolicy`] for this protocol-mode session.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "reserved for production ACP session selection when podbot host is enabled"
        )
    )]
    #[must_use]
    pub const fn with_capability_policy(mut self, policy: CapabilityPolicy) -> Self {
        self.capability_policy = policy;
        self
    }
}

/// Convert exec-session options into the lower-level [`ProtocolSessionOptions`]
/// consumed by the protocol proxy loop.
pub(super) const fn protocol_session_options(
    options: &ExecSessionOptions,
) -> ProtocolSessionOptions {
    ProtocolSessionOptions::new()
        .with_stdin_forwarding_disabled(options.disable_protocol_stdin_forwarding)
        .with_capability_policy(options.capability_policy)
}

/// Select whether ACP initialization masking and outbound denial are enabled.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "MaskOnly and MaskAndDeny remain unused until podbot host wires the opt-in"
    )
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CapabilityPolicy {
    /// Pure byte proxy; no ACP-specific behaviour.
    #[default]
    Disabled,
    /// Init-time capability masking only (Step 2.6.1 behaviour).
    MaskOnly,
    /// Init-time masking plus runtime method denylist (Step 2.6.2 behaviour).
    MaskAndDeny,
}

impl CapabilityPolicy {
    /// Return `true` when the policy should rewrite the first ACP
    /// `initialize` frame to mask blocked capabilities.
    pub(crate) const fn rewrites_initialize(self) -> bool {
        matches!(self, Self::MaskOnly | Self::MaskAndDeny)
    }

    /// Return `true` when the policy should enforce the runtime
    /// method denylist on agent-emitted frames.
    pub(crate) const fn allows_runtime_enforcement(self) -> bool {
        matches!(self, Self::MaskAndDeny)
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for exec session capability policies.

    use mockable::MockEnv;
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::override_set(Ok(String::from("1")), true)]
    #[case::no_override(Err(std::env::VarError::NotPresent), false)]
    fn composition_resolves_the_stdin_override(
        #[case] value: Result<String, std::env::VarError>,
        #[case] expected_disabled: bool,
    ) {
        let mut env = MockEnv::new();
        env.expect_raw()
            .withf(|key| key == "PODBOT_DISABLE_STDIN_FORWARDING_FOR_TESTS")
            .times(1)
            .return_once(move |_| value);

        let opts = ExecSessionOptions::from_composition_with_env(&env);

        assert_eq!(
            opts.disable_host_stdin, expected_disabled,
            "the attached host-stdin policy must follow the override"
        );
        assert_eq!(
            opts.disable_protocol_stdin_forwarding, expected_disabled,
            "the protocol host-stdin policy must follow the override"
        );
    }

    #[test]
    fn exec_session_options_default_enables_stdin_forwarding() {
        let opts = ExecSessionOptions::new();
        assert!(
            !opts.disable_protocol_stdin_forwarding,
            "stdin forwarding should be enabled by default",
        );
        assert_eq!(opts.capability_policy, CapabilityPolicy::Disabled);
    }

    #[test]
    fn exec_session_options_disable_flag_can_be_set() {
        let opts = ExecSessionOptions::new().with_protocol_stdin_forwarding_disabled(true);
        assert!(
            opts.disable_protocol_stdin_forwarding,
            "stdin forwarding should be disabled after setting the flag",
        );
    }

    #[test]
    fn exec_session_options_builder_is_non_mutating() {
        let original = ExecSessionOptions::new();
        let updated = original
            .clone()
            .with_protocol_stdin_forwarding_disabled(true);
        assert!(
            !original.disable_protocol_stdin_forwarding,
            "original should be unchanged",
        );
        assert!(
            updated.disable_protocol_stdin_forwarding,
            "updated copy should have the flag set",
        );
    }

    #[test]
    fn protocol_session_options_reflects_exec_session_options_flag() {
        let enabled_opts = ExecSessionOptions::new().with_protocol_stdin_forwarding_disabled(false);
        let disabled_opts = ExecSessionOptions::new().with_protocol_stdin_forwarding_disabled(true);

        let enabled_proto = protocol_session_options(&enabled_opts);
        let disabled_proto = protocol_session_options(&disabled_opts);

        assert_eq!(
            enabled_proto,
            ProtocolSessionOptions::new().with_stdin_forwarding_disabled(false),
        );
        assert_eq!(
            disabled_proto,
            ProtocolSessionOptions::new().with_stdin_forwarding_disabled(true),
        );
    }

    #[test]
    fn protocol_session_options_reflects_mask_only_policy() {
        let opts = ExecSessionOptions::new().with_capability_policy(CapabilityPolicy::MaskOnly);

        assert_eq!(
            protocol_session_options(&opts),
            ProtocolSessionOptions::new().with_capability_policy(CapabilityPolicy::MaskOnly),
        );
    }

    #[test]
    fn protocol_session_options_reflects_mask_and_deny_policy() {
        let opts = ExecSessionOptions::new().with_capability_policy(CapabilityPolicy::MaskAndDeny);

        assert_eq!(
            protocol_session_options(&opts),
            ProtocolSessionOptions::new().with_capability_policy(CapabilityPolicy::MaskAndDeny),
        );
    }

    #[test]
    fn capability_policy_rewrites_initialize_for_masked_modes() {
        assert!(!CapabilityPolicy::Disabled.rewrites_initialize());
        assert!(CapabilityPolicy::MaskOnly.rewrites_initialize());
        assert!(CapabilityPolicy::MaskAndDeny.rewrites_initialize());
    }

    #[test]
    fn capability_policy_runtime_enforcement_only_for_mask_and_deny() {
        assert!(!CapabilityPolicy::Disabled.allows_runtime_enforcement());
        assert!(!CapabilityPolicy::MaskOnly.allows_runtime_enforcement());
        assert!(CapabilityPolicy::MaskAndDeny.allows_runtime_enforcement());
    }
}
