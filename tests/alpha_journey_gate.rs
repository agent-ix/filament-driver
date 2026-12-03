//! Focused checks for the alpha journey gate's released archive interface.

use ix_trace_rs::trace;
use std::process::Command;

#[trace("FR-030-AC-1")]
#[test]
fn help_exposes_the_explicit_host_archive_route() {
    let output = Command::new(env!("CARGO_BIN_EXE_alpha-journey-gate"))
        .arg("--help")
        .output()
        .expect("run alpha journey gate help");
    let stdout = String::from_utf8(output.stdout).expect("help is UTF-8");

    assert!(output.status.success(), "help failed: {stdout}");
    assert!(
        stdout.contains("--released-archive PATH --expected-fsl-revision REVISION"),
        "help should describe the explicit archive and revision mode; got:\n{stdout}"
    );
}

#[trace("FR-031-AC-1")]
#[test]
fn help_exposes_the_stranger_release_route() {
    let output = Command::new(env!("CARGO_BIN_EXE_alpha-journey-gate"))
        .arg("--help")
        .output()
        .expect("run help");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(stdout.contains("--stranger-release TAG --examples PATH --expected-version VERSION --expected-fsl-revision REVISION"));
}

#[trace("FR-031-AC-3")]
#[test]
fn stranger_release_refuses_local_binary_substitution_before_docker() {
    let output = Command::new(env!("CARGO_BIN_EXE_alpha-journey-gate"))
        .args([
            "--stranger-release",
            "v9.8.7",
            "--fsl-binary",
            "/private/candidate",
        ])
        .output()
        .expect("run invalid stranger route");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8");
    assert!(
        stderr.contains("unsupported stranger install argument --fsl-binary"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("PASS"));
}
