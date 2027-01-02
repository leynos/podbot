//! Compile-fail proof that stable embedders cannot call
//! `ExecContext::with_client_for_tests` without the `internal` feature.

use podbot::api::ExecContext;

fn main() {
    let runtime = tokio::runtime::Handle::current();
    let _ = ExecContext::with_client_for_tests((), &runtime);
}
