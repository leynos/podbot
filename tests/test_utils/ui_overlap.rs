//! Bounded two-child rendezvous for the compile-contract concurrency regression.

use std::{
    io,
    sync::mpsc,
    thread,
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
    let signals = tempfile::tempdir()?;
    let [first_name, second_name] = TESTS.map(|test| format!("{module}::{test}"));
    let (first_tx, first_rx) = mpsc::channel();
    let (second_tx, second_rx) = mpsc::channel();
    let path = signals.path();
    thread::scope(move |scope| {
        // Every harness acquires the locks in TESTS order, including when
        // another copy of this regression shares the same target directory.
        scope.spawn(move || {
            ui_verification::run_parent(&first_name, |child| {
                child.env(SIGNAL_DIR, path);
                first_tx.send(()).expect("second launcher must be waiting");
                second_rx.recv().expect("second lock must be held");
            })
            .expect("first UI child must run");
        });
        first_rx.recv().expect("first lock must be held");
        ui_verification::run_parent(&second_name, move |child| {
            child.env(SIGNAL_DIR, path);
            second_tx.send(()).expect("first launcher must be waiting");
        })
        .expect("second UI child must run");
    });
    let dir = Dir::open_ambient_dir(signals.path(), ambient_authority())?;
    let [first, second] = TESTS;
    if dir.read_to_string(first)? == dir.read_to_string(second)? {
        return Err(io::Error::other("UI children shared a target directory"));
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
