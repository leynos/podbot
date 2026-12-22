//! Result combination for the agent run lifecycle.
//!
//! A run has a primary result and a cleanup result. Keeping the precedence
//! rule in its own small module keeps the orchestration file within the line
//! limit while making the failure-ordering contract explicit.

use crate::api::CommandOutcome;
use crate::error::Result as PodbotResult;

/// Preserve the primary result while reporting a secondary failure.
pub(super) fn combine(
    primary: PodbotResult<CommandOutcome>,
    secondary: PodbotResult<()>,
) -> PodbotResult<CommandOutcome> {
    match (primary, secondary) {
        (Ok(outcome), Ok(())) => Ok(outcome),
        (Ok(_), Err(error)) | (Err(error), Ok(())) => Err(error),
        (Err(error), Err(secondary_error)) => {
            tracing::warn!(
                %secondary_error,
                "secondary cleanup failed after the primary run error"
            );
            Err(error)
        }
    }
}
