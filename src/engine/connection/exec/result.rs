//! Result of a completed container exec session.

/// Outcome of a container command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecResult {
    /// Daemon-assigned identifier of the exec session that completed.
    pub(super) exec_id: String,
    /// Process exit status obtained after daemon inspect reports completion.
    pub(super) exit_code: i64,
}

impl ExecResult {
    /// Return daemon-assigned exec identifier.
    #[cfg(any(feature = "internal", test))]
    #[must_use]
    pub fn exec_id(&self) -> &str {
        &self.exec_id
    }

    /// Return command exit code captured from exec inspect.
    #[must_use]
    pub const fn exit_code(&self) -> i64 {
        self.exit_code
    }
}
