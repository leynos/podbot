//! Fresh-consumer canary: use the embedding boundary as a host would.
//!
//! `exec` needs a container engine, so it is linked here and not called.
//!
//! The `fresh-consumer` check builds this program in a new workspace, against the
//! packaged crate, at the declared `rust-version` and with freshly resolved
//! dependencies, so it may use only the public API. It needs no network,
//! credential or fixture, and fails by not compiling or by a failed assertion.
//!
//! A canary is a small program that uses the library as a new dependant would.
//! This one is declared in `[package.metadata.df12.consumer]` in `Cargo.toml` and
//! run by `.github/workflows/fresh-consumer.yml`; see "Consumer check" in
//! `docs/developers-guide.md`.
//!
//! `black_box` keeps the compiler from discarding the function that is only
//! referenced, so it is still compiled and linked.

use podbot::api::{CommandOutcome, ExecRequest, RepositoryRef, RunRequest, exec};
use podbot::config::AppConfig;
use podbot::error::Result;

fn main() -> Result<()> {
    let repository = RepositoryRef::parse("owner/name")?;
    let run = RunRequest::new("owner/name", "main")?;
    let request = ExecRequest::new("sandbox", vec!["true".to_owned()])?;
    let entry: fn(&AppConfig, &ExecRequest) -> Result<CommandOutcome> = exec;
    let config = AppConfig::default();

    std::hint::black_box((entry, config, repository));
    assert_eq!(run.branch(), "main", "the run request must keep its branch");
    assert_eq!(
        request.container(),
        "sandbox",
        "the exec request must keep its container"
    );
    Ok(())
}
