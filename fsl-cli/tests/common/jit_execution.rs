// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise linked engine selection through the installed CLI contract.

use std::fs;
use std::path::Path;
use std::process::Command;

use ix_trace_rs::trace;
use serde_json::{json, Value};

use super::{provider_run, test_provider_path, FSL, PROVIDER_BACKEND};

/// The provider writes this marker before hello, even if no request is sent.
fn fixture(root: &Path, requirements: bool) -> Value {
    let (request, _) = provider_run(
        root,
        &[vec![
            PROVIDER_BACKEND.to_owned(),
            "unbounded".to_owned(),
            "proved".to_owned(),
            root.join("sent").display().to_string(),
            root.join("shutdown").display().to_string(),
            "-".to_owned(),
            "-".to_owned(),
            root.join("started").display().to_string(),
        ]],
    );
    let mut input: Value = serde_json::from_slice(&fs::read(request).unwrap()).unwrap();
    if !requirements {
        input["request"]["call"]
            .as_object_mut()
            .unwrap()
            .remove("requirements");
    }
    input
}

fn run(root: &Path, configured: bool, args: &[&str], exit: i32) -> (Value, Vec<u8>) {
    run_with_provider_start(root, configured, args, exit, configured)
}

fn run_before_providers(
    root: &Path,
    configured: bool,
    args: &[&str],
    exit: i32,
) -> (Value, Vec<u8>) {
    let output = run_with_provider_start(root, configured, args, exit, false);
    assert!(!root.join("started").exists());
    output
}

fn run_with_provider_start(
    root: &Path,
    configured: bool,
    args: &[&str],
    exit: i32,
    provider_started: bool,
) -> (Value, Vec<u8>) {
    let mut command = Command::new(FSL);
    command
        .current_dir(root)
        .args(["run", "run.json", "--format", "json"])
        .args(args);
    if configured {
        command.args(["--provider-config", "providers.json"]);
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(exit), "{command:?} {output:?}");
    let expected_stderr = if provider_started && !cfg!(target_os = "linux") {
        format!(
            "process provider `{}`: max_memory_bytes is not enforced on this platform\n",
            test_provider_path::executable().display()
        )
    } else {
        String::new()
    };
    assert_eq!(output.stderr, expected_stderr.as_bytes(), "{output:?}");
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["format"], "filament-outcome/1", "{document}");
    assert_eq!(document["operation"], "execute", "{document}");
    assert!(document.get("backend").is_none(), "{document}");
    (document, output.stdout)
}

fn write_input(root: &Path, input: &Value) {
    fs::write(root.join("run.json"), input.to_string()).unwrap();
}

fn success(document: &Value, expected: bool) {
    assert_eq!(document["category"], "success", "{document}");
    assert_eq!(
        document["result"],
        json!({"kind":"completed","value":{"type":"boolean","value":expected}}),
        "{document}"
    );
}

#[trace("FR-004-AC-11", "FR-013-AC-18")]
#[test]
fn linked_jit_matches_explicit_and_default_interpreter() {
    for configured in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write_input(root, &fixture(root, configured));
        let (document, jit) = run(root, configured, &["--engine", "jit"], 0);
        success(&document, true);
        if configured {
            assert!(root.join("started").is_file());
            assert!(root.join("sent").is_file());
            assert!(root.join("shutdown").is_file());
            let record = &document["items"][0]["record"];
            assert_eq!(record["backend"], PROVIDER_BACKEND, "{document}");
            assert_eq!(record["result"], "proved", "{document}");
        }
        assert_eq!(
            run(root, configured, &["--engine", "interpreter"], 0).1,
            jit
        );
        assert_eq!(run(root, configured, &[], 0).1, jit);
    }
}

fn unsupported(document: &Value, cause: &str, backend: &str) {
    assert_eq!(document["category"], "unsupported", "{document}");
    assert_eq!(document.get("result"), Some(&Value::Null), "{document}");
    let diagnostic = &document["diagnostics"][0];
    assert_eq!(diagnostic["code"], "unimplemented_capability", "{document}");
    assert_eq!(diagnostic["cause"], cause, "{document}");
    assert_eq!(diagnostic["details"]["backend"], backend, "{document}");
}

#[trace("FR-004-AC-1", "FR-004-AC-11", "FR-013-AC-18")]
#[test]
fn linked_jit_refuses_an_untranslatable_entry_without_fallback() {
    for configured in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut input = fixture(root, false);
        fs::write(
            root.join("even.native"),
            "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"filament.value.complete/v1\";\n\
             function stamped using v(): Boolean pure { Timestamp(0) = Timestamp(1) }\n",
        )
        .unwrap();
        input["request"]["call"] = json!({"function":"stamped","arguments":[]});
        write_input(root, &input);
        let (document, _) = run(root, configured, &["--engine", "jit"], 21);
        unsupported(&document, "untranslatable-entry", "jit");
        let details = &document["diagnostics"][0]["details"];
        assert_eq!(details["construct"], "value-type", "{document}");
        assert!(
            details["construct_name"]
                .as_str()
                .unwrap()
                .contains("Timestamp"),
            "{document}"
        );
        assert!(details["location"].is_object(), "{document}");
        let (interpreted, bytes) = run(root, configured, &["--engine", "interpreter"], 0);
        success(&interpreted, false);
        assert_eq!(run(root, configured, &[], 0).1, bytes);
    }
}

#[trace("FR-004-AC-2", "FR-004-AC-3", "FR-004-AC-11")]
#[test]
fn engine_preflight_order() {
    for configured in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (unknown, _) = run_before_providers(root, configured, &["--engine", "gpu"], 20);
        assert_eq!(unknown["category"], "refusal");
        assert_eq!(unknown["diagnostics"][0]["code"], "invalid-request");
        assert!(unknown["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("gpu"));
        let (absent, _) = run_before_providers(
            root,
            configured,
            &["--engine", "aot", "--clocks", "missing.json"],
            21,
        );
        unsupported(&absent, "backend-not-supplied", "aot");
        assert_eq!(absent.get("last_stage"), Some(&Value::Null));
        let mut input = fixture(root, configured);
        let (aot, _) = run_before_providers(root, configured, &["--engine", "aot"], 21);
        unsupported(&aot, "backend-not-supplied", "aot");
        write_input(root, &json!({"format":"native-run/1","request":{}}));
        let (malformed, _) = run_before_providers(root, configured, &["--engine", "jit"], 20);
        assert_eq!(
            malformed["diagnostics"][0]["code"], "invalid-request",
            "{malformed}"
        );
        input["request"].as_object_mut().unwrap().remove("call");
        input["request"]["model_based_test"] = json!({"clause":"Small","seed":7,"max_cases":20});
        write_input(root, &input);
        let (other, _) = run_before_providers(root, configured, &["--engine", "jit"], 21);
        unsupported(&other, "backend-not-supplied", "jit");
        assert!(!root.join("started").exists());
        assert!(!root.join("sent").exists());
    }
}

#[trace("FR-004-AC-14")]
#[test]
fn aot_toolchain_option_stops_before_inputs_and_providers() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let toolchain = ["--aot-toolchain", "missing-toolchain.json"];

    let (unlinked, _) = run_before_providers(
        root,
        true,
        &[&["--engine", "aot"][..], &toolchain].concat(),
        21,
    );
    unsupported(&unlinked, "backend-not-supplied", "aot");
    assert_eq!(unlinked["last_stage"], Value::Null);

    for engine in [None, Some("interpreter"), Some("jit"), Some("aot")] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write_input(root, &fixture(root, true));
        let mut arguments = Vec::new();
        if let Some(engine) = engine {
            arguments.extend(["--engine", engine]);
        }
        arguments.extend(toolchain);
        if engine == Some("aot") {
            arguments.extend(toolchain);
        }
        let (refusal, _) = run_before_providers(root, true, &arguments, 20);
        assert_eq!(refusal["last_stage"], Value::Null, "{refusal}");
        let diagnostic = &refusal["diagnostics"][0];
        assert_eq!(diagnostic["code"], "invalid-request", "{refusal}");
        let message = diagnostic["message"].as_str().unwrap();
        let expected = if engine == Some("aot") {
            "--aot-toolchain may be supplied only once"
        } else {
            "--aot-toolchain requires --engine aot"
        };
        assert!(message.contains(expected), "{refusal}");
        assert!(!root.join("started").exists());
    }

    // With the input absent, the same invalid option still fails at request
    // parsing before the CLI attempts to read run.json or start a provider.
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let (missing_input, _) = run_before_providers(
        root,
        true,
        &[
            "--engine",
            "aot",
            "--aot-toolchain",
            "missing-toolchain.json",
            "--aot-toolchain",
            "duplicate.json",
        ],
        20,
    );
    assert_eq!(missing_input["last_stage"], Value::Null, "{missing_input}");
    assert!(missing_input["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("--aot-toolchain may be supplied only once"));
}

#[trace("FR-004-AC-12", "FR-003-AC-3")]
#[test]
fn run_jit_limit_overrides() {
    for configured in [false, true] {
        let (setting, bound, raised, other, cause) = (
            "prepare.code_bytes",
            1,
            67108864,
            "s1.nodes=50000",
            "input-bytes-exceeded",
        );
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        write_input(root, &fixture(root, configured));
        let limited = format!("{setting}={bound}");
        let (refusal, _) = run_before_providers(
            root,
            configured,
            &["--engine", "interpreter", "--limit", &limited],
            20,
        );
        let diagnostic = &refusal["diagnostics"][0];
        assert_eq!(diagnostic["code"], "invalid-request", "{refusal}");
        assert!(
            diagnostic["message"].as_str().unwrap().contains(setting),
            "{refusal}"
        );
        let invoke = |operand: &str, exit| {
            run(
                root,
                configured,
                &["--engine", "jit", "--limit", operand, "--limit", other],
                exit,
            )
            .0
        };
        let incomplete = invoke(&limited, 22);
        assert_eq!(incomplete["category"], "incomplete", "{incomplete}");
        assert_eq!(incomplete.get("result"), Some(&Value::Null), "{incomplete}");
        let diagnostic = &incomplete["diagnostics"][0];
        assert_eq!(diagnostic["code"], "stage_limit_exceeded", "{incomplete}");
        assert_eq!(diagnostic["cause"], cause, "{incomplete}");
        assert_eq!(diagnostic.get("locus"), Some(&Value::Null), "{incomplete}");
        let details = &diagnostic["details"];
        assert_eq!(details["kind"], cause);
        assert_eq!(details["setting"], setting);
        assert_eq!(details["bound"], bound.to_string());
        assert!(details["actual"].as_str().unwrap().parse::<u64>().unwrap() > bound);
        assert!(!root.join("sent").exists());
        success(&invoke(&format!("{setting}={raised}"), 0), true);
        assert_eq!(root.join("sent").is_file(), configured);
    }
}

#[trace("FR-004-AC-11")]
#[test]
fn jit_value_limit_is_distinct_from_preparation() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write_input(root, &fixture(root, false));
    let args = ["--limit", "value.value_occurrences=0"];
    let (document, expected) = run(root, false, &args, 22);
    assert_eq!(document["result"]["kind"], "incomplete");
    assert_eq!(
        document["result"]["limit"]["setting"],
        "value.value_occurrences"
    );
    assert_eq!(
        run(root, false, &["--engine", "jit", "--limit", args[1]], 22).1,
        expected
    );
}
