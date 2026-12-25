//! Checks the port against what omp 19.8.14 does, as `parity/generate.ts` recorded it.

#[path = "parity/compare.rs"]
mod compare;
#[path = "parity/sessions.rs"]
mod sessions;
#[path = "parity/units.rs"]
mod units;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// `tests/parity/<folder>`.
fn fixtures(folder: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity").join(folder)
}

/// Fails unless the JSON files of a fixture folder are exactly those the tests named `tests` read.
fn assert_all_tested(folder: &str, tests: &[&str]) {
    let files: BTreeSet<String> = fs::read_dir(fixtures(folder))
        .expect("the fixture folder is readable")
        .map(|entry| entry.expect("a folder entry is readable").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .map(|path| path.file_stem().expect("a JSON file has a name").to_string_lossy().into_owned())
        .collect();
    let tested: BTreeSet<String> = tests.iter().map(|test| file_name(test)).collect();
    let untested: Vec<_> = files.difference(&tested).collect();
    let gone: Vec<_> = tested.difference(&files).collect();
    assert!(
        untested.is_empty() && gone.is_empty(),
        "{folder}: files without a test {untested:?}, tests without a file {gone:?}"
    );
}

/// The fixture a test reads: its own name, dashed.
fn file_name(test: &str) -> String {
    test.replace('_', "-")
}
