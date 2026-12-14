// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise the real signal listener while a source call is still evaluating.

use std::fs;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use ix_trace_rs::trace;
use serde_json::{json, Value};

use super::{provider_run, FSL, PROVIDER_BACKEND};

/// The adapter pauses on the execution handle's 10,000th poll. The identical
/// program at depth zero completes without reaching that poll. Only recursive
/// evaluation varies, so this synchronization excludes intake and preparation.
fn invoke(engine: &str, provider: bool, depth: u64, deadline: bool) -> Output {
    let directory = tempfile::tempdir().expect("run signal directory");
    let root = directory.path();
    let marker = root.join("evaluating");
    let sent = root.join("sent");
    let shutdown = root.join("shutdown");
    let (request, config) = provider_run(
        root,
        &[vec![
            PROVIDER_BACKEND.to_owned(),
            "unbounded".to_owned(),
            "proved".to_owned(),
            sent.display().to_string(),
            shutdown.display().to_string(),
        ]],
    );
    fs::write(
        root.join("even.native"),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         function Walk using v(n: Int[0, 1000000]): Boolean pure decreases(n) {\
         if n = 0 then true else Walk(n - 1) }\n\
         function Even using v(n: Int[0, 1000000], x: Integer): Boolean pure {\
         if x * 2 - x = x then Walk(n) else false }\n",
    )
    .expect("recursive evaluation fixture");
    let mut input: Value = serde_json::from_slice(&fs::read(&request).unwrap()).unwrap();
    let call = &mut input["request"]["call"];
    call["arguments"][0]["value"]["value"] = json!(depth.to_string());
    call["arguments"].as_array_mut().unwrap().push(json!({
        "parameter": "x", "value": {"type": "integer", "value": "3"}
    }));
    let mut command = Command::new(FSL);
    command.arg("run").arg(&request);
    if provider {
        command.arg("--provider-config").arg(config);
    } else {
        call.as_object_mut().unwrap().remove("requirements");
    }
    fs::write(&request, input.to_string()).unwrap();
    command.env_remove("TC018_RUN_DEADLINE");
    if deadline {
        command.env("TC018_RUN_DEADLINE", "1");
    }
    let mut child = command
        .args(["--engine", engine, "--format", "json"])
        .env("TC018_RUN_ACTIVE", &marker)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start fsl run");
    let end = Instant::now() + Duration::from_secs(30);
    let mut signalled = false;
    while child.try_wait().unwrap().is_none() {
        if !signalled && marker.exists() {
            let status = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .expect("send SIGTERM to the active CLI");
            assert!(status.success());
            signalled = true;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            panic!(
                "timed out running {engine} provider={provider}: {:?}",
                child.wait_with_output()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        signalled,
        depth > 0,
        "{engine} provider={provider}: {output:?}"
    );
    if provider {
        assert_eq!(sent.exists(), depth == 0, "provider dispatch: {output:?}");
        assert!(shutdown.exists(), "provider cleanup: {output:?}");
    }
    output
}

fn check_signal(engine: &str, provider: bool, deadline: bool) {
    let output = invoke(engine, provider, 1_000_000, deadline);
    assert_eq!(
        output.status.code(),
        Some(22),
        "{engine} provider={provider}: {output:?}"
    );
    let document: Value = serde_json::from_slice(&output.stdout).expect("one outcome");
    assert_eq!(document["format"], "filament-outcome/1");
    assert_eq!(document["operation"], "execute");
    assert_eq!(document["category"], "incomplete");
    assert_eq!(document.get("last_stage"), Some(&Value::Null));
    assert_eq!(document.get("result"), Some(&Value::Null));
    assert_eq!(document["items"], json!([]));
    let diagnostics = document["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{document}");
    assert_eq!(diagnostics[0]["code"], "cancelled");
    assert_eq!(
        diagnostics[0]["cause"],
        if deadline { "deadline" } else { "requested" }
    );
}

#[trace("FR-004-AC-13")]
#[test]
fn run_reports_sigterm_during_execution() {
    for engine in ["interpreter", "jit"] {
        for provider in [false, true] {
            let control = invoke(engine, provider, 0, false);
            assert_eq!(control.status.code(), Some(0), "{control:?}");
            let document: Value = serde_json::from_slice(&control.stdout).unwrap();
            assert_eq!(document["result"]["kind"], "completed", "{document}");
            check_signal(engine, provider, false);
        }
    }
}

#[trace("FR-004-AC-13")]
#[test]
fn execution_deadline_wins() {
    for engine in ["interpreter", "jit"] {
        for provider in [false, true] {
            check_signal(engine, provider, true);
        }
    }
}
