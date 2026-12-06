use assert_cmd::Command;
use predicates::prelude::*;

#[test]
fn version_is_printed() {
    Command::cargo_bin("batchwright")
        .expect("binary should build")
        .arg("--version")
        .assert()
        .success()
        .stdout("batchwright 0.1.0\n");
}

#[test]
fn description_is_printed_without_arguments() {
    Command::cargo_bin("batchwright")
        .expect("binary should build")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Batchwright inference server bootstrap",
        ));
}

#[test]
fn unknown_argument_is_rejected() {
    Command::cargo_bin("batchwright")
        .expect("binary should build")
        .arg("--not-a-real-option")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}
