// SPDX-License-Identifier: AGPL-3.0-or-later
//! The linked SMT provider and its FSL settlement through the public CLI.

use std::path::Path;
use std::process::{Command, Output};
#[cfg(unix)]
use std::{os::unix::fs::symlink, path::PathBuf};

use ix_trace_rs::trace;
#[cfg(unix)]
use serde_json::json;
use serde_json::Value;

#[cfg(unix)]
#[path = "common/test_provider_path.rs"]
mod test_provider_path;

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
    let path = solver_config(directory.path(), cvc5, z3);
    invoke_analyze(request, Some(&path))
}

#[cfg(unix)]
fn solver_config(directory: &Path, cvc5: &Path, z3: Option<&Path>) -> PathBuf {
    let path = directory.join("providers.json");
    std::fs::create_dir(directory.join("solvers")).expect("solver alias directory");
    symlink(cvc5, directory.join("solvers/cvc5")).expect("create cvc5 alias");
    let mut selection = json!({"cvc5_path": "solvers/cvc5"});
    if let Some(z3) = z3 {
        symlink(z3, directory.join("solvers/z3")).expect("create Z3 alias");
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
    path
}

fn invoke_analyze(request: &str, config: Option<&Path>) -> (Option<i32>, Value) {
    let cwd = tempfile::tempdir().expect("analyze working directory outside the config directory");
    parse_analyze_output(
        analyze_command(request, config, cwd.path())
            .output()
            .expect("run public analyze"),
    )
}

fn analyze_command(request: &str, config: Option<&Path>, cwd: &Path) -> Command {
    let mut command = Command::new(FSL);
    command
        .current_dir(cwd)
        .arg("analyze")
        .arg(Path::new(FIXTURES).join(request));
    if let Some(path) = config {
        command.arg("--provider-config").arg(path);
    }
    command.args(["--format", "json"]);
    command
}

fn parse_analyze_output(output: Output) -> (Option<i32>, Value) {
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
#[trace(
    "TC-051",
    "FR-009-AC-33",
    "FR-009-AC-34",
    "FR-009-AC-35",
    "FR-006-AC-36"
)]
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
    assert_tool_identity(&proved["accounting"]["tool"], "cvc5");
    assert_tool_identity(&proved["accounting"]["cross_check_tool"], "z3");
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
    assert_tool_identity(&proved["accounting"]["tool"], "cvc5");
    assert!(
        proved["accounting"].get("cross_check_tool").is_none(),
        "{primary_only}"
    );
    assert!(
        proved["accounting"]["warnings"].as_array().is_some_and(
            |warnings| warnings.contains(&json!({"code": "cross-check-absent", "tool": "z3"}))
        ),
        "{primary_only}"
    );

    let directory = tempfile::tempdir().expect("directory without an alternate solver");
    let (_, failed_probe) = analyze(
        "analyze-smt-unlimited.json",
        &cvc5,
        Some(&directory.path().join("missing-z3")),
    );
    let accounting = &failed_probe["items"][0]["accounting"];
    assert_tool_identity(&accounting["tool"], "cvc5");
    assert!(
        accounting.get("cross_check_tool").is_none(),
        "{failed_probe}"
    );
}

/// IR-1709 AC-71: the public CLI returns a replayable one-step witness whose
/// operation argument is outside the old small enumeration ranges.
#[cfg(unix)]
#[trace("TC-900", "FR-315-AC-71")]
#[test]
#[ignore = "requires FILAMENT_CVC5_BIN and a host with solver memory enforcement"]
fn linked_smt_finds_large_operation_parameter_through_analyze() {
    let cvc5 = executable("FILAMENT_CVC5_BIN");
    let (code, outcome) = analyze("analyze-smt-large-parameter.json", &cvc5, None);
    assert_eq!(code, Some(10), "{outcome}");
    let item = &outcome["items"][0];
    assert_eq!(item["record"]["backend"], "smt", "{outcome}");
    assert_eq!(item["record"]["result"], "refuted", "{outcome}");
    assert_eq!(item["replay"]["reproduced"], true, "{outcome}");
    let prefix = item["counterexample"]["prefix"]
        .as_array()
        .expect("the solver witness carries a native transition prefix");
    assert_eq!(prefix.len(), 1, "{outcome}");
    let step = &prefix[0];
    assert!(
        step["transition"]["operation"]
            .as_str()
            .is_some_and(|operation| operation.ends_with("/Gadget/widen")),
        "the witness names the fixture's widen operation: {outcome}"
    );
    assert!(
        step["transition"]["arguments"]
            .to_string()
            .contains("70000"),
        "the transition argument is the solver-selected value outside the old range: {outcome}"
    );
}

#[cfg(unix)]
fn assert_tool_identity(value: &Value, name: &str) {
    assert_eq!(value["name"], name, "{value}");
    assert!(
        value["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty()),
        "{value}"
    );
    assert!(value.get("verdict").is_none(), "{value}");
}

#[cfg(unix)]
#[trace("TC-051", "FR-009-AC-35", "FSpec-FR-331-AC-104")]
#[test]
#[ignore = "requires FILAMENT_CVC5_BIN, the built fsl-test-provider and solver memory enforcement"]
fn linked_smt_writer_keeps_only_started_alternate_tool_identities() {
    let cvc5 = executable("FILAMENT_CVC5_BIN");
    for mode in [
        "z3-query-disagrees",
        "z3-query-stopped",
        "z3-query-never-starts",
    ] {
        let directory = tempfile::tempdir().expect("solver control directory");
        let working = tempfile::tempdir().expect("separate working directory");
        let controlled = directory.path().join(mode);
        std::fs::copy(test_provider_path::executable(), &controlled).expect("install Z3 control");
        let config = solver_config(directory.path(), &cvc5, Some(&controlled));
        let mut command =
            analyze_command("analyze-smt-bounded.json", Some(&config), working.path());
        let output = if mode == "z3-query-stopped" {
            interrupt_analyze(command, &controlled.with_extension("started"))
        } else {
            command
                .output()
                .expect("run public analyze with scoped Z3 control")
        };
        let (code, outcome) = parse_analyze_output(output);
        let item = &outcome["items"][0];
        let accounting = &item["accounting"];
        assert_tool_identity(&accounting["tool"], "cvc5");
        if mode == "z3-query-never-starts" {
            assert!(controlled.with_extension("probed").exists() && !controlled.exists());
            assert!(accounting.get("cross_check_tool").is_none(), "{outcome}");
        } else {
            assert_eq!(
                accounting["cross_check_tool"],
                json!({"name":"z3","version":"4.16.0"}),
                "{outcome}"
            );
        }
        if mode == "z3-query-disagrees" {
            assert_eq!(item["record"]["result"], "proved", "{outcome}");
            assert_eq!(item["record"]["certification"], "certified", "{outcome}");
            assert_eq!(
                item["record"]["cross_check"],
                json!({"tool":"z3","verdict":"refuted"}),
                "{outcome}"
            );
        } else if mode == "z3-query-stopped" {
            assert_eq!(code, Some(22), "{outcome}");
            assert_eq!(item["record"]["result"], "incomplete", "{outcome}");
            assert_eq!(
                item["record"]["cause"],
                json!({"kind":"cancelled","source":"requested"}),
                "{outcome}"
            );
        }
    }
}

#[cfg(unix)]
fn interrupt_analyze(mut command: Command, started: &Path) -> Output {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start public analyze");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut interrupted = false;
    while child.try_wait().expect("poll analyze").is_none() {
        if !interrupted && started.exists() {
            let signal = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .expect("interrupt the active analyze process");
            assert!(signal.success());
            interrupted = true;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("analyze did not finish: {:?}", child.wait_with_output());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().expect("read analyze outcome");
    assert!(
        interrupted,
        "the alternate query did not reach its launch marker: {output:?}"
    );
    output
}
