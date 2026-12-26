// SPDX-License-Identifier: AGPL-3.0-or-later

use std::process::Command;

use filament_driver::AnalyzeNegotiation;
use fsl_replay::Cancel;
use ix_trace_rs::trace;
use serde_json::{json, Value};

const FSL: &str = env!("CARGO_BIN_EXE_fsl");

#[test]
#[trace("FSpec-FR-301-AC-1", "FR-821-AC-8")]
fn flow_report_cli_matches_api_and_refuses_options_it_cannot_apply() {
    let directory = tempfile::tempdir().expect("temporary test directory");
    let report_path = directory.path().join("flow-report.json");
    let report = json!({
        "schema":"quire.flow-report/v1",
        "rules":[{
            "name":"high-risk",
            "subject":["connection"],
            "match":[{"path":[],"field":"risk","any_of":["high"]}],
            "unless_any":[],
            "check":"high-risk",
            "remediations":[],
            "_rationale":"CLI route fixture"
        }],
        "vocabularies":{},
        "facts":{"connection":[{
            "id":"CONN-1",
            "path":"connection.md",
            "fields":{"risk":"high"},
            "edges":[]
        }]},
        "denials":[],
        "remediations":[]
    });
    let report_bytes = serde_json::to_vec(&report).expect("serialize fixture report");
    std::fs::write(&report_path, &report_bytes).expect("write fixture report");

    let mut negotiation = AnalyzeNegotiation::fsl().expect("FSL analyze negotiation");
    let expected =
        fsl_command::command::analyze_flow_report(&report_bytes, &mut negotiation, &Cancel::new())
            .expect("flow analysis API result");
    let output = Command::new(FSL)
        .args(["analyze", "--flow-report"])
        .arg(&report_path)
        .args(["--format", "json"])
        .output()
        .expect("run fsl flow-report route");
    assert_eq!(
        output.status.code(),
        Some(i32::from(expected.exit_code)),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Value = serde_json::from_slice(&output.stdout).expect("CLI outcome document");
    assert_eq!(actual, *expected.value.as_value());
    assert_eq!(actual["operation"], "analyze");

    for extra in [
        vec!["--provider-config", "providers.json"],
        vec!["--provider-limit", "max_frame_bytes=1"],
        vec!["--limit", "accounting.steps=1"],
    ] {
        let output = Command::new(FSL)
            .args(["analyze", "--flow-report"])
            .arg(&report_path)
            .args(extra)
            .args(["--format", "json"])
            .output()
            .expect("run refused flow-report options");
        assert_eq!(output.status.code(), Some(20));
        let refusal: Value = serde_json::from_slice(&output.stdout).expect("refusal document");
        assert_eq!(refusal["operation"], "analyze");
        assert!(
            refusal.to_string().contains("--flow-report"),
            "refusal did not name the flow-report option: {refusal}"
        );
    }

    let oversized_path = directory.path().join("oversized-flow-report.json");
    let oversized = std::fs::File::create(&oversized_path).expect("create oversized report");
    let max_report_bytes = fsl_cst::SyntaxLimits::default().source_bytes;
    oversized
        .set_len(u64::try_from(max_report_bytes).unwrap() + 1)
        .expect("make report exceed the intake limit");
    let output = Command::new(FSL)
        .args(["analyze", "--flow-report"])
        .arg(&oversized_path)
        .args(["--format", "json"])
        .output()
        .expect("run oversized flow-report refusal");
    assert_eq!(output.status.code(), Some(20));
    let refusal: Value = serde_json::from_slice(&output.stdout).expect("refusal document");
    assert!(
        refusal.to_string().contains("flow report exceeds"),
        "oversized report refusal was not bounded: {refusal}"
    );
}
