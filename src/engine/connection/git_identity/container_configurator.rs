//! Container-side Git identity configuration.
//!
//! Executes `git config --global user.name` and
//! `git config --global user.email` within a running container using
//! the injected [`ContainerExecClient`].

use crate::engine::{CancelToken, ContainerExecClient, EngineConnector, ExecMode, ExecRequest};
use crate::error::PodbotError;

use super::host_reader::HostGitIdentity;

/// Warning message for missing Git user.name configuration.
const MISSING_NAME_WARNING: &str = "git user.name is not configured on the host";

/// Warning message for missing Git user.email configuration.
const MISSING_EMAIL_WARNING: &str = "git user.email is not configured on the host";

/// Outcome of configuring Git identity in a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitIdentityResult {
    /// Both name and email were configured successfully.
    Configured {
        /// The configured `user.name`.
        name: String,
        /// The configured `user.email`.
        email: String,
    },
    /// Only some identity fields were configured.
    Partial {
        /// The configured `user.name`, if set.
        name: Option<String>,
        /// The configured `user.email`, if set.
        email: Option<String>,
        /// Warning messages for missing fields.
        warnings: Vec<String>,
    },
    /// No identity fields were available on the host.
    NoneConfigured {
        /// Warning messages explaining the absence.
        warnings: Vec<String>,
    },
}

/// Classifies the completeness of host Git identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdentityCompleteness {
    /// Both name and email are present.
    Complete,
    /// At least one of name or email is missing.
    Partial,
    /// Neither name nor email is present.
    None,
}

/// Determines the completeness of the host Git identity.
const fn classify_identity(identity: &HostGitIdentity) -> IdentityCompleteness {
    match (&identity.name, &identity.email) {
        (None, None) => IdentityCompleteness::None,
        (Some(_), Some(_)) => IdentityCompleteness::Complete,
        _ => IdentityCompleteness::Partial,
    }
}

/// Execution context for configuring Git identity in a container.
///
/// Groups the runtime handle, exec client, container identifier, and optional
/// cancellation token so callers can opt into cancellation without widening
/// the argument list.
pub(crate) struct GitIdentityExecutor<'a, C: ContainerExecClient + Sync> {
    runtime: &'a tokio::runtime::Handle,
    client: &'a C,
    container_id: &'a str,
    cancel: Option<&'a CancelToken>,
}

impl<'a, C: ContainerExecClient + Sync> GitIdentityExecutor<'a, C> {
    /// Create an executor that runs `git config` without cancellation.
    #[must_use]
    pub(crate) const fn new(
        runtime: &'a tokio::runtime::Handle,
        client: &'a C,
        container_id: &'a str,
    ) -> Self {
        Self {
            runtime,
            client,
            container_id,
            cancel: None,
        }
    }

    /// Attach an optional cancellation token observed by each `git config`
    /// exec.
    #[must_use]
    pub(crate) const fn with_cancel(mut self, cancel: Option<&'a CancelToken>) -> Self {
        self.cancel = cancel;
        self
    }

    /// Configure Git identity using host-read values.
    ///
    /// Executes `git config --global user.name` and/or
    /// `git config --global user.email` for each value present in `identity`.
    /// Missing values produce warnings rather than errors.
    ///
    /// # Errors
    ///
    /// Returns `ContainerError::ExecFailed` if a `git config` command fails or
    /// is cancelled before its pending exec completes.
    pub(crate) fn configure(
        &self,
        identity: &HostGitIdentity,
    ) -> Result<GitIdentityResult, PodbotError> {
        match classify_identity(identity) {
            IdentityCompleteness::None => Ok(GitIdentityResult::NoneConfigured {
                warnings: vec![
                    String::from(MISSING_NAME_WARNING),
                    String::from(MISSING_EMAIL_WARNING),
                ],
            }),
            IdentityCompleteness::Complete => self.configure_complete_identity(identity),
            IdentityCompleteness::Partial => self.configure_partial_identity(identity),
        }
    }

    fn configure_complete_identity(
        &self,
        identity: &HostGitIdentity,
    ) -> Result<GitIdentityResult, PodbotError> {
        // Pattern match to extract values; this function is only called
        // when classify_identity returns Complete
        let (Some(name), Some(email)) = (&identity.name, &identity.email) else {
            // This should never happen if classify_identity is correct, but we
            // handle it gracefully by falling back to partial configuration
            return self.configure_partial_identity(identity);
        };

        self.set_git_config("user.name", name)?;
        self.set_git_config("user.email", email)?;
        Ok(GitIdentityResult::Configured {
            name: name.clone(),
            email: email.clone(),
        })
    }

    fn configure_partial_identity(
        &self,
        identity: &HostGitIdentity,
    ) -> Result<GitIdentityResult, PodbotError> {
        let mut warnings = Vec::new();

        if let Some(name) = &identity.name {
            self.set_git_config("user.name", name)?;
        } else {
            warnings.push(String::from(MISSING_NAME_WARNING));
        }

        if let Some(email) = &identity.email {
            self.set_git_config("user.email", email)?;
        } else {
            warnings.push(String::from(MISSING_EMAIL_WARNING));
        }

        Ok(GitIdentityResult::Partial {
            name: identity.name.clone(),
            email: identity.email.clone(),
            warnings,
        })
    }

    fn set_git_config(&self, key: &str, value: &str) -> Result<(), PodbotError> {
        let command = vec![
            String::from("git"),
            String::from("config"),
            String::from("--global"),
            String::from(key),
            String::from(value),
        ];
        let request = ExecRequest::new(self.container_id, command, ExecMode::Detached)?;
        let result = match self.cancel {
            Some(token) => EngineConnector::exec_with_cancel(
                self.runtime,
                self.client,
                &request,
                token.clone(),
            )?,
            None => EngineConnector::exec(self.runtime, self.client, &request)?,
        };

        if result.exit_code() != 0 {
            return Err(super::git_identity_exec_failed(
                self.container_id,
                format!(
                    "git config --global {key} failed with exit code {}",
                    result.exit_code()
                ),
            ));
        }

        Ok(())
    }
}

/// Configure Git identity in a container using host-read values.
///
/// Executes `git config --global user.name` and/or
/// `git config --global user.email` for each value present in
/// `identity`. Missing values produce warnings rather than errors.
///
/// # Errors
///
/// Returns `ContainerError::ExecFailed` if a `git config` command
/// fails inside the container.
pub fn configure_git_identity<C: ContainerExecClient + Sync>(
    runtime: &tokio::runtime::Handle,
    client: &C,
    container_id: &str,
    identity: &HostGitIdentity,
) -> Result<GitIdentityResult, PodbotError> {
    GitIdentityExecutor::new(runtime, client, container_id).configure(identity)
}

#[cfg(test)]
mod tests {
    //! Unit tests for the container git-identity configurator.

    use std::io;

    use super::*;
    use crate::engine::connection::git_identity::host_reader::HostGitIdentity;
    use crate::engine::{CreateExecFuture, InspectExecFuture, ResizeExecFuture, StartExecFuture};

    use bollard::exec::{CreateExecOptions, ResizeExecOptions, StartExecOptions};
    use mockall::mock;
    use rstest::rstest;

    mock! {
        ExecClient {}
        impl ContainerExecClient for ExecClient {
            fn create_exec(
                &self,
                container_id: &str,
                options: CreateExecOptions<String>,
            ) -> CreateExecFuture<'_>;
            fn start_exec(
                &self,
                exec_id: &str,
                options: Option<StartExecOptions>,
            ) -> StartExecFuture<'_>;
            fn inspect_exec(&self, exec_id: &str) -> InspectExecFuture<'_>;
            fn resize_exec(
                &self,
                exec_id: &str,
                options: ResizeExecOptions,
            ) -> ResizeExecFuture<'_>;
        }
    }

    fn make_runtime() -> io::Result<(tokio::runtime::Runtime, tokio::runtime::Handle)> {
        let rt = tokio::runtime::Runtime::new()?;
        let handle = rt.handle().clone();
        Ok((rt, handle))
    }

    fn make_exec_client(exit_code: i64) -> MockExecClient {
        let mut client = MockExecClient::new();
        client.expect_create_exec().returning(|_, _| {
            Box::pin(async {
                Ok(bollard::exec::CreateExecResults {
                    id: String::from("exec-1"),
                })
            })
        });
        client
            .expect_start_exec()
            .returning(|_, _| Box::pin(async { Ok(bollard::exec::StartExecResults::Detached) }));
        client.expect_inspect_exec().returning(move |_| {
            Box::pin(async move {
                Ok(bollard::models::ExecInspectResponse {
                    exit_code: Some(exit_code),
                    running: Some(false),
                    ..Default::default()
                })
            })
        });
        client
    }

    #[test]
    fn returns_none_configured_when_both_fields_absent() {
        let (_rt, handle) = make_runtime().expect("test requires a Tokio runtime");
        // No exec expectations — no container commands should be issued.
        let client = MockExecClient::new();
        let identity = HostGitIdentity {
            name: None,
            email: None,
        };

        let result = configure_git_identity(&handle, &client, "c1", &identity)
            .expect("should succeed with NoneConfigured");

        assert!(
            matches!(result, GitIdentityResult::NoneConfigured { .. }),
            "Expected NoneConfigured, got {result:?}"
        );
        if let GitIdentityResult::NoneConfigured { warnings } = result {
            assert!(warnings.iter().any(|w| w.contains("user.name")));
            assert!(warnings.iter().any(|w| w.contains("user.email")));
        }
    }

    #[test]
    fn returns_configured_when_both_fields_present() {
        let (_rt, handle) = make_runtime().expect("test requires a Tokio runtime");
        let client = make_exec_client(0);
        let identity = HostGitIdentity {
            name: Some(String::from("Alice")),
            email: Some(String::from("alice@example.com")),
        };

        let result = configure_git_identity(&handle, &client, "c2", &identity)
            .expect("should succeed with Configured");

        assert!(
            matches!(result, GitIdentityResult::Configured { .. }),
            "Expected Configured, got {result:?}"
        );
        if let GitIdentityResult::Configured { name, email } = result {
            assert_eq!(name, "Alice");
            assert_eq!(email, "alice@example.com");
        }
    }

    #[rstest]
    #[case(Some("Bob"), None, "user.email")]
    #[case(None, Some("carol@example.com"), "user.name")]
    fn returns_partial_when_one_field_present(
        #[case] name: Option<&str>,
        #[case] email: Option<&str>,
        #[case] missing_warning: &str,
    ) {
        let (_rt, handle) = make_runtime().expect("test requires a Tokio runtime");
        let client = make_exec_client(0);
        let identity = HostGitIdentity {
            name: name.map(String::from),
            email: email.map(String::from),
        };

        let result = configure_git_identity(&handle, &client, "c3", &identity)
            .expect("should succeed with Partial");

        assert!(
            matches!(result, GitIdentityResult::Partial { .. }),
            "Expected Partial, got {result:?}"
        );
        if let GitIdentityResult::Partial {
            name: actual_name,
            email: actual_email,
            warnings,
        } = result
        {
            assert_eq!(actual_name.as_deref(), name);
            assert_eq!(actual_email.as_deref(), email);
            assert!(
                warnings.iter().any(|w| w.contains(missing_warning)),
                "Expected warning containing '{missing_warning}', got {warnings:?}"
            );
        }
    }

    #[test]
    fn propagates_exec_failure_as_error() {
        let (_rt, handle) = make_runtime().expect("test requires a Tokio runtime");
        let client = make_exec_client(1);
        let identity = HostGitIdentity {
            name: Some(String::from("Alice")),
            email: Some(String::from("alice@example.com")),
        };

        let result = configure_git_identity(&handle, &client, "c5", &identity);

        match result {
            Err(PodbotError::Container(crate::error::ContainerError::ExecFailed { .. })) => {}
            other => panic!("Expected Err(ExecFailed), got {other:?}"),
        }
    }
}
