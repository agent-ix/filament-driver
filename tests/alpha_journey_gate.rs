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
