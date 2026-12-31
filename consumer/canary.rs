//! Fresh-consumer canary: use the embedding boundary as a host would.
//!
//! `exec` needs a container engine, so it is linked here and not called.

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
    assert_eq!(run.branch(), "main");
    assert_eq!(request.container(), "sandbox");
    Ok(())
}
