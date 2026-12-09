use std::env;
use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::*;

fn binary_path() -> PathBuf {
    if let Some(path) = env::var_os("BATCHWRIGHT_BIN") {
        return PathBuf::from(path);
    }

    if let (Some(srcdir), Some(workspace)) =
        (env::var_os("TEST_SRCDIR"), env::var_os("TEST_WORKSPACE"))
    {
        return PathBuf::from(srcdir)
            .join(workspace)
            .join("src/batchwright");
    }

    assert_cmd::cargo::cargo_bin("batchwright")
}

#[test]
fn version_is_printed() {
    Command::new(binary_path())
        .arg("--version")
        .assert()
        .success()
        .stdout("batchwright 0.1.0\n");
}

#[test]
fn description_is_printed_without_arguments() {
    Command::new(binary_path())
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Batchwright multi-model inference server",
        ));
}

#[test]
fn unknown_argument_is_rejected() {
    Command::new(binary_path())
        .arg("--not-a-real-option")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}
