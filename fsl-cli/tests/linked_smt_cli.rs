// SPDX-License-Identifier: AGPL-3.0-or-later
//! The linked SMT provider and its FSL settlement through the public CLI.

use std::path::Path;
use std::process::Command;
#[cfg(unix)]
use std::{os::unix::fs::symlink, path::PathBuf};

use ix_trace_rs::trace;
#[cfg(unix)]
use serde_json::json;
use serde_json::Value;

const FSL: &str = env!("CARGO_BIN_EXE_fsl");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

#[cfg(unix)]
fn executable(variable: &str) -> PathBuf {
    let value = std::env::var_os(variable)
        .unwrap_or_else(|| panic!("set {variable} to run the live SMT test"));
    std::path::absolute(value).expect("resolve solver executable")
}

#[cfg(unix)]
fn analyze(request: &str, cvc5: &Path, z3: Option<&Path>) -> (Option<i32>, Value) {
    let directory = tempfile::tempdir().expect("provider config directory");
    let path = directory.path().join("providers.json");
    std::fs::create_dir(directory.path().join("solvers")).expect("solver alias directory");
    symlink(cvc5, directory.path().join("solvers/cvc5")).expect("create cvc5 alias");
    let mut selection = json!({"cvc5_path": "solvers/cvc5"});
    if let Some(z3) = z3 {
        symlink(z3, directory.path().join("solvers/z3")).expect("create Z3 alias");
        selection["z3_path"] = json!("solvers/z3");
    }
    std::fs::write(
        &path,
        json!({
            "format": "filament.provider-config/v1",
            "providers": [],
            "linked_smt": selection,
        })
        .to_string(),
    )
    .expect("write the named provider configuration");
    invoke_analyze(request, Some(&path))
}

fn invoke_analyze(request: &str, config: Option<&Path>) -> (Option<i32>, Value) {
    let cwd = tempfile::tempdir().expect("analyze working directory outside the config directory");
    let mut command = Command::new(FSL);
    command
        .current_dir(cwd.path())
        .arg("analyze")
        .arg(Path::new(FIXTURES).join(request));
    if let Some(path) = config {
        command.arg("--provider-config").arg(path);
    }
    let output = command
        .args(["--format", "json"])
        .output()
        .expect("run public analyze");
    let outcome = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    (output.status.code(), outcome)
}

#[trace("TC-051", "FR-006-AC-36")]
#[test]
fn linked_smt_requests_remain_unregistered_without_configuration() {
    for request in ["analyze-smt-bounded.json", "analyze-smt-unlimited.json"] {
        let (code, outcome) = invoke_analyze(request, None);
        assert_eq!(code, Some(20), "{request}: {outcome}");
        let items = outcome["items"]
            .as_array()
            .expect("per-item backend refusals");
        assert!(!items.is_empty(), "{request}: {outcome}");
        for item in items {
            assert_eq!(item["request"]["backend"], "smt", "{request}: {item}");
            assert_eq!(
                item["record"]["diagnostic"]["cause"], "unknown-backend",
                "{request}: {item}"
            );
        }
    }
}

#[cfg(unix)]
#[trace("TC-051", "FR-009-AC-27")]
#[test]
#[ignore = "requires FILAMENT_CVC5_BIN and a host with solver memory enforcement"]
fn linked_smt_certifies_bounded_counter_through_analyze() {
    let cvc5 = executable("FILAMENT_CVC5_BIN");
    let (code, outcome) = analyze("analyze-smt-bounded.json", &cvc5, None);
    assert_eq!(code, Some(0), "{outcome}");
    let item = &outcome["items"][0];
    assert_eq!(item["record"]["backend"], "smt", "{outcome}");
    assert_eq!(item["record"]["result"], "proved", "{outcome}");
    assert_eq!(item["record"]["certification"], "certified", "{outcome}");
    assert_eq!(
        item["record"]["basis"]["type"], "bounded-complete",
        "{outcome}"
    );
    assert_eq!(item["record"]["basis"]["depth"], 3, "{outcome}");
    assert_eq!(item["certificate"]["checker"], "smt-proof", "{outcome}");
    assert_eq!(item["certificate"]["accepted"], true, "{outcome}");

    let directory = tempfile::tempdir().expect("directory without a cvc5 executable");
    let (code, absent) = analyze(
        "analyze-smt-bounded.json",
        &directory.path().join("missing-cvc5"),
        None,
    );
    assert_eq!(code, Some(21), "{absent}");
    let item = &absent["items"][0];
    assert_eq!(item["record"]["settled_by"], "result", "{absent}");
    assert_eq!(item["record"]["backend"], "smt", "{absent}");
    assert_eq!(item["record"]["result"], "unsupported", "{absent}");
    assert_eq!(
        item["record"]["diagnostic"]["cause"], "tool-unavailable",
        "{absent}"
    );
}

#[cfg(unix)]
#[trace("TC-051", "FR-009-AC-33", "FR-009-AC-34", "FR-006-AC-36")]
#[test]
#[ignore = "requires FILAMENT_CVC5_BIN, FILAMENT_Z3_BIN and a host with solver memory enforcement"]
fn linked_smt_checks_unlimited_integer_invariant_and_replays_refutation() {
    let cvc5 = executable("FILAMENT_CVC5_BIN");
    let z3 = executable("FILAMENT_Z3_BIN");
    let (code, outcome) = analyze("analyze-smt-unlimited.json", &cvc5, Some(&z3));
    assert_eq!(code, Some(10), "{outcome}");
    let proved = &outcome["items"][0];
    assert_eq!(proved["record"]["backend"], "smt", "{outcome}");
    assert_eq!(proved["record"]["result"], "proved", "{outcome}");
    assert_eq!(proved["record"]["basis"]["type"], "inductive", "{outcome}");
    assert_eq!(
        proved["record"]["cross_check"],
        json!({"tool": "z3", "verdict": "proved"}),
        "{outcome}"
    );
    let refuted = &outcome["items"][1];
    assert_eq!(refuted["record"]["backend"], "smt", "{outcome}");
    assert_eq!(refuted["record"]["result"], "refuted", "{outcome}");
    assert!(refuted["counterexample"].is_object(), "{outcome}");
    assert_eq!(refuted["replay"]["reproduced"], true, "{outcome}");
    let target = refuted["replay"]["target"]["state_clause"]
        .as_str()
        .unwrap_or_else(|| panic!("a replay target for the Positive declaration: {refuted}"));
    assert!(target.ends_with("Positive"), "{target}");
    let (_, original) = invoke_analyze("analyze-smt-unlimited.json", None);
    let original_claim = &original["items"][1]["request"]["claim"];
    assert!(
        original_claim["node"].is_object() && original_claim["occurrence"].is_object(),
        "{original}"
    );
    assert_eq!(&refuted["request"]["claim"], original_claim, "{refuted}");

    let (code, primary_only) = analyze("analyze-smt-unlimited.json", &cvc5, None);
    assert_eq!(code, Some(10), "{primary_only}");
    let proved = &primary_only["items"][0];
    assert_eq!(proved["record"]["result"], "proved", "{primary_only}");
    assert!(
        proved["accounting"]["warnings"].as_array().is_some_and(
            |warnings| warnings.contains(&json!({"code": "cross-check-absent", "tool": "z3"}))
        ),
        "{primary_only}"
    );
}
