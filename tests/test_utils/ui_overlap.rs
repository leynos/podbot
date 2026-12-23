//! Bounded two-child rendezvous for the compile-contract concurrency regression.

use std::{
    io, thread,
    time::{Duration, Instant},
};

use cap_std::{ambient_authority, fs::Dir};
use mockable::{DefaultEnv, Env};

use super::ui_verification;

const SIGNAL_DIR: &str = "PODBOT_UI_OVERLAP_DIR";
const TESTS: [&str; 2] = [
    "stable_repository_clone_signatures_compile",
    "stable_exec_context_signatures_compile",
];

/// Start the real fixture tests and verify both callbacks reported distinct trees.
pub(super) fn verify(module: &str) -> io::Result<()> {
    let [first_name, second_name] = TESTS.map(|test| format!("{module}::{test}"));
    let guards =
        ui_verification::reserve_pair([&first_name, &second_name]).map_err(io::Error::other)?;
    // The verified Cargo root is UTF-8 even when the system TMPDIR is not.
    let [first_guard, second_guard] = guards;
    let target_dirs = [
        first_guard.target_dir().to_owned(),
        second_guard.target_dir().to_owned(),
    ];
    let signals = tempfile::tempdir_in(first_guard.target_dir())?;
    let path = signals.path();
    let launch = |name: &str, guard| {
        ui_verification::run_parent(name, guard, |child| {
            child.env(SIGNAL_DIR, path);
        })
        .expect("reserved UI child must run");
    };
    thread::scope(|scope| {
        scope.spawn(move || launch(&first_name, first_guard));
        scope.spawn(move || launch(&second_name, second_guard));
    });
    let dir = Dir::open_ambient_dir(signals.path(), ambient_authority())?;
    let [first, second] = TESTS;
    if dir.read_to_string(first)? == dir.read_to_string(second)? {
        return Err(io::Error::other("UI children shared a target directory"));
    }
    verify_generated_manifests(&target_dirs)
}

/// Require both children to leave real, distinct trybuild manifests.
fn verify_generated_manifests(target_dirs: &[camino::Utf8PathBuf; 2]) -> io::Result<()> {
    let manifests = target_dirs
        .each_ref()
        .map(|target| target.join("tests/trybuild/podbot/Cargo.toml"));
    for manifest in &manifests {
        if !manifest.as_std_path().is_file() {
            return Err(io::Error::other(format!(
                "missing generated trybuild manifest at {manifest}"
            )));
        }
    }
    if manifests[0] == manifests[1] {
        return Err(io::Error::other(
            "UI children generated the same trybuild manifest",
        ));
    }
    Ok(())
}

/// Hold each callback until its peer enters, before trybuild starts compilation.
pub(super) fn signal_registration(test: &str) -> io::Result<()> {
    let Some(path) = DefaultEnv.string(SIGNAL_DIR) else {
        return Ok(());
    };
    let dir = Dir::open_ambient_dir(path, ambient_authority())?;
    let target = DefaultEnv
        .string("CARGO_TARGET_DIR")
        .ok_or_else(|| io::Error::other("missing UI target directory"))?;
    dir.write(test, target)?;
    let start = Instant::now();
    while !TESTS.iter().all(|name| dir.exists(name)) {
        if start.elapsed() >= Duration::from_secs(60) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "UI registrations did not overlap",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
