//! Contracts for per-test UI verification scratch directories.

use std::{sync::mpsc, thread, time::Duration};

use camino::{Utf8Path, Utf8PathBuf};
use rstest::{fixture, rstest};

use super::{
    VerificationError,
    scratch::{ScratchDirectory, scratch_target_dir, target_from_tmp},
};

/// Convert a temporary workspace path into the UTF-8 path used by the scratch API.
fn utf8_workspace(path: &std::path::Path) -> Result<Utf8PathBuf, std::path::PathBuf> {
    Utf8PathBuf::from_path_buf(path.to_path_buf())
}

/// Create a temporary workspace and its UTF-8 root for scratch-lock tests.
#[fixture]
fn scratch_workspace() -> std::io::Result<(tempfile::TempDir, Utf8PathBuf)> {
    let workspace = tempfile::tempdir()?;
    let root = utf8_workspace(workspace.path()).map_err(|path| {
        std::io::Error::other(format!("non-UTF-8 workspace path: {}", path.display()))
    })?;
    Ok((workspace, root))
}

#[rstest]
#[case::relative_environment("tests/target")]
#[case::command_line("tests/../alternate")]
#[case::spaces("custom target")]
fn outer_cargo_selection_survives_the_package_working_directory(#[case] selection: &str) {
    let root = Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join(selection);
    let tmp = root.join("tmp");
    assert_eq!(target_from_tmp(&tmp).expect("Cargo-selected target"), root);
}

#[rstest]
#[case::missing("")]
#[case::relative("target/tmp")]
#[case::unexpected("/target/other")]
fn invalid_cargo_temp_never_falls_back_to_shared_output(#[case] tmp: &str) {
    assert!(target_from_tmp(Utf8Path::new(tmp)).is_err());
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

#[rstest]
fn scratch_lock_waits_for_the_current_holder(
    scratch_workspace: std::io::Result<(tempfile::TempDir, Utf8PathBuf)>,
) {
    let (_workspace, base) = scratch_workspace.expect("the scratch workspace should exist");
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

#[rstest]
fn distinct_tests_do_not_wait_for_another_tests_lock(
    scratch_workspace: std::io::Result<(tempfile::TempDir, Utf8PathBuf)>,
) {
    let (_workspace, base) = scratch_workspace.expect("the scratch workspace should exist");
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

#[test]
fn overlapping_names_fail_before_locking() {
    assert!(matches!(
        super::reserve_pair(["compile_contract::same"; 2]),
        Err(VerificationError::InvalidTestName(_))
    ));
}

#[rstest]
fn busy_second_tree_releases_the_first_before_retry(
    scratch_workspace: std::io::Result<(tempfile::TempDir, Utf8PathBuf)>,
) {
    use super::scratch::{try_pair, wait_for_scratch};

    let (_workspace, root) = scratch_workspace.expect("the scratch workspace should exist");
    let names = ["compile_contract::first", "compile_contract::second"];
    let [first, second] = names;
    let held = ScratchDirectory::acquire(&root, second).expect("reserve second tree");
    let blocked = wait_for_scratch(|| try_pair(&root, names), Duration::ZERO);
    assert!(matches!(
        blocked,
        Err(VerificationError::ScratchDirectory { source, .. })
            if source.kind() == std::io::ErrorKind::TimedOut
    ));
    // Concurrent forks can retain duplicate descriptors until exec.
    let release_budget = Duration::from_secs(5);
    let free = wait_for_scratch(
        || ScratchDirectory::try_acquire(&root, first),
        release_budget,
    )
    .expect("first tree must remain available");
    drop((free, held));
    let _both = wait_for_scratch(|| try_pair(&root, names), release_budget)
        .expect("both trees should now be available");
}

#[test]
fn expired_budget_prevents_a_late_successful_retry() {
    let mut attempts = 0;
    let result = super::scratch::wait_for_scratch(
        || {
            attempts += 1;
            if attempts == 1 {
                Err(VerificationError::ScratchDirectory {
                    path: Utf8PathBuf::from("busy.lock"),
                    source: std::io::ErrorKind::WouldBlock.into(),
                })
            } else {
                Ok(())
            }
        },
        Duration::from_millis(1),
    );
    assert!(matches!(
        result,
        Err(VerificationError::ScratchDirectory { source, .. })
            if source.kind() == std::io::ErrorKind::TimedOut
    ));
    assert_eq!(attempts, 1);
}

#[rstest]
#[case::case_fold("alpha", "Alpha")]
#[case::combining_mark("x", "x\u{301}")]
#[case::normalization("é", "e\u{301}")]
fn filesystem_folding_keeps_test_names_distinct(#[case] left: &str, #[case] right: &str) {
    let path = |name| {
        scratch_target_dir(Utf8Path::new("/target"), name)
            .expect("valid identifier")
            .into_string()
    };
    let (first, second) = (path(left), path(right));
    assert!(first.is_ascii() && second.is_ascii());
    assert!(!first.eq_ignore_ascii_case(&second));
}

#[rstest]
fn long_encoded_identifiers_preserve_their_distinct_suffixes(
    scratch_workspace: std::io::Result<(tempfile::TempDir, Utf8PathBuf)>,
) {
    let (_workspace, root) = scratch_workspace.expect("the scratch workspace should exist");
    let common = "東京".repeat(15);
    let first = format!("compile_contract::{common}a");
    let second = format!("compile_contract::{common}b");
    let [left, right] = super::scratch::try_pair(&root, [&first, &second])
        .expect("long encoded identifiers must fit and acquire separate locks");
    assert_ne!(
        left.target_dir(),
        right.target_dir(),
        "long encoded names must retain distinct scratch directories"
    );
}
