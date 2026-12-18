//! Compile-pass proof that `ExecContext::with_client_for_tests` accepts a
//! minimal `ContainerExecClient` implementation when `internal` is enabled.

use bollard::exec::{
    CreateExecOptions, CreateExecResults, ResizeExecOptions, StartExecOptions, StartExecResults,
};
use bollard::models::ExecInspectResponse;
use podbot::api::ExecContext;
use podbot::engine::{
    ContainerExecClient, CreateExecFuture, InspectExecFuture, ResizeExecFuture, StartExecFuture,
};

struct MinimalExecClient;

impl ContainerExecClient for MinimalExecClient {
    fn create_exec(
        &self,
        _container_id: &str,
        _options: CreateExecOptions<String>,
    ) -> CreateExecFuture<'_> {
        Box::pin(async {
            Ok(CreateExecResults {
                id: String::from("minimal-exec-id"),
            })
        })
    }

    fn start_exec(
        &self,
        _exec_id: &str,
        _options: Option<StartExecOptions>,
    ) -> StartExecFuture<'_> {
        Box::pin(async { Ok(StartExecResults::Detached) })
    }

    fn inspect_exec(&self, _exec_id: &str) -> InspectExecFuture<'_> {
        Box::pin(async {
            Ok(ExecInspectResponse {
                running: Some(false),
                exit_code: Some(0),
                ..ExecInspectResponse::default()
            })
        })
    }

    fn resize_exec(&self, _exec_id: &str, _options: ResizeExecOptions) -> ResizeExecFuture<'_> {
        Box::pin(async { Ok(()) })
    }
}

fn build_context(runtime_handle: &tokio::runtime::Handle) -> ExecContext {
    ExecContext::with_client_for_tests(MinimalExecClient, runtime_handle)
}

fn main() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let _context = build_context(runtime.handle());
}
