//! Contracts for per-test UI verification scratch directories.

use std::{ffi::OsString, sync::mpsc, thread, time::Duration};

use camino::{Utf8Path, Utf8PathBuf};
use rstest::rstest;

use super::{
    VerificationError,
    scratch::{ScratchDirectory, base_target_directory, scratch_target_dir},
    tests::reader_with,
};

/// Build the default target directory expected when no override is present.
fn default_target_dir() -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target")
}

/// Convert a temporary workspace path into the UTF-8 path used by the scratch API.
fn utf8_workspace(path: &std::path::Path) -> Result<Utf8PathBuf, std::path::PathBuf> {
    Utf8PathBuf::from_path_buf(path.to_path_buf())
}

#[rstest]
#[case::configured(Some("/custom/target"), Utf8PathBuf::from("/custom/target"))]
#[case::absent(None, default_target_dir())]
#[case::empty(Some(""), default_target_dir())]
fn target_directory_prefers_a_non_empty_cargo_override(
    #[case] configured: Option<&'static str>,
    #[case] expected: Utf8PathBuf,
) {
    let reader = reader_with(
        configured
            .map(|value| vec![("CARGO_TARGET_DIR", OsString::from(value))])
            .unwrap_or_default(),
    );
    assert_eq!(
        base_target_directory(&reader).expect("the target directory should resolve"),
        expected,
        "CARGO_TARGET_DIR must take precedence only when it has a value"
    );
}

#[test]
fn scratch_directories_are_keyed_by_qualified_test_name() {
    let base = Utf8Path::new("/target");
    let first = scratch_target_dir(base, "compile_contract::stable_a")
        .expect("a qualified test name should map to a scratch directory");
    let repeated = scratch_target_dir(base, "compile_contract::stable_a")
        .expect("repeated runs should resolve the same scratch directory");
    let sibling = scratch_target_dir(base, "compile_contract::stable_b")
        .expect("a sibling test should resolve a distinct scratch directory");

    assert_eq!(
        first,
        Utf8Path::new("/target/ui-verification/compile_contract/stable_a"),
        "the qualified test name must key the reusable directory"
    );
    assert_eq!(first, repeated, "repeated runs must reuse warm output");
    assert_ne!(first, sibling, "distinct tests must not share a directory");
}

#[rstest]
#[case::empty("")]
#[case::empty_segment("compile_contract::::test")]
#[case::leading_separator("::test")]
#[case::trailing_separator("test::")]
#[case::parent_component("compile_contract::..")]
#[case::current_component("compile_contract::.")]
#[case::slash("compile_contract::a/b")]
#[case::backslash("compile_contract::a\\b")]
#[case::colon("compile_contract::a:b")]
#[case::control("compile_contract::a\nb")]
fn unsafe_test_names_are_rejected(#[case] qualified_test: &str) {
    let result = scratch_target_dir(Utf8Path::new("/target"), qualified_test);
    assert!(
        matches!(result, Err(VerificationError::InvalidTestName(ref name)) if name == qualified_test),
        "a test name must not escape or corrupt the scratch root"
    );
}

#[test]
fn scratch_lock_waits_for_the_current_holder() {
    let workspace = tempfile::tempdir().expect("a temporary workspace should be created");
    let base = utf8_workspace(workspace.path())
        .expect("the temporary workspace path should be valid Unicode");
    let first = ScratchDirectory::acquire(&base, "compile_contract::shared")
        .expect("the first scratch lock should be acquired");
    assert!(
        first.target_dir().as_std_path().is_dir(),
        "the scratch directory should exist while locked"
    );

    let (ready_tx, ready_rx) = mpsc::channel();
    let (acquired_tx, acquired_rx) = mpsc::channel();
    let waiter_base = base.clone();
    let waiter = thread::spawn(move || {
        ready_tx
            .send(())
            .expect("the ready signal should be delivered");
        let second = ScratchDirectory::acquire(&waiter_base, "compile_contract::shared")
            .expect("the second scratch lock should eventually be acquired");
        acquired_tx
            .send(second.target_dir().to_path_buf())
            .expect("the acquisition signal should be delivered");
    });

    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the waiter should start promptly");
    assert!(
        acquired_rx
            .recv_timeout(Duration::from_millis(250))
            .is_err(),
        "a second holder must wait while the first lock is held"
    );
    drop(first);
    let acquired = acquired_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the waiter should acquire the lock after release");
    assert_eq!(
        acquired,
        base.join("ui-verification/compile_contract/shared"),
        "the waiting run should reuse the same scratch directory"
    );
    waiter.join().expect("the waiter thread should finish");
}

#[test]
fn distinct_tests_do_not_wait_for_another_tests_lock() {
    let workspace = tempfile::tempdir().expect("a temporary workspace should be created");
    let base = utf8_workspace(workspace.path())
        .expect("the temporary workspace path should be valid Unicode");
    let _first = ScratchDirectory::acquire(&base, "compile_contract::first")
        .expect("the first scratch lock should be acquired");

    let (acquired_tx, acquired_rx) = mpsc::channel();
    let second_base = base.clone();
    let second = thread::spawn(move || {
        let scratch = ScratchDirectory::acquire(&second_base, "compile_contract::second")
            .expect("a distinct scratch lock should be acquired immediately");
        acquired_tx
            .send(scratch.target_dir().to_path_buf())
            .expect("the acquisition signal should be delivered");
    });

    let second_dir = acquired_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("a distinct test must not wait for another test's lock");
    assert_eq!(
        second_dir,
        base.join("ui-verification/compile_contract/second"),
        "the second test should use its own scratch directory"
    );
    second.join().expect("the second thread should finish");
}
