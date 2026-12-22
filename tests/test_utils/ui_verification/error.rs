//! Semantic errors for the shared synchronous UI verification boundary.

use camino::Utf8PathBuf;
use thiserror::Error;

use super::compatibility_toolchain;

/// Errors selecting a provisioned, compatible nested Cargo verification route.
#[derive(Debug, Error)]
pub enum VerificationError {
    /// An environment input could not be represented safely as Unicode.
    #[error("UI verification requires a Unicode {0} value")]
    NonUnicode(&'static str),
    /// Cargo could not identify an absolute scratch root.
    #[error("invalid integration-test CARGO_TARGET_TMPDIR for UI scratch: {0}")]
    InvalidCargoTemp(Utf8PathBuf),
    /// A qualified test name cannot name a portable scratch directory.
    #[error("UI verification test name {0:?} cannot name a scratch directory")]
    InvalidTestName(String),
    /// A test's trybuild scratch directory or lock could not be prepared.
    #[error("cannot prepare UI verification scratch directory {path}: {source}")]
    ScratchDirectory {
        /// Directory or lock file that could not be prepared.
        path: Utf8PathBuf,
        /// Underlying filesystem or locking failure.
        #[source]
        source: std::io::Error,
    },
    /// Caller flags are outside the explicitly supported verification contract.
    #[error("unsupported UI verification flags: {0}; use the LLVM compatibility route")]
    UnsupportedFlags(String),
    /// A Cargo profile explicitly selects an incompatible backend.
    #[error("UI verification rejects non-LLVM profile backend override {0}")]
    ProfileBackend(String),
    /// An unqualified workspace wrapper could change compiler selection.
    #[error(
        "UI verification cannot prove an injected RUSTC_WORKSPACE_WRAPPER route; use the qualified coverage/admission wrapper route"
    )]
    WorkspaceWrapper,
    /// Rustup could not resolve the compatibility Cargo executable.
    #[error(
        "cannot resolve compatibility tooling: {0}; run rustup toolchain install {toolchain}",
        toolchain = compatibility_toolchain(env!("CARGO_PKG_RUST_VERSION"))
    )]
    Provisioning(String),
}
