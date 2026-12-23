// SPDX-License-Identifier: AGPL-3.0-or-later
//! Caller overrides through the public canonical run coordinator.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use fsl_command::command::{self, RequestOverrides, RunLimits};
use fsl_foundation::Setting;
use ix_trace_rs::trace;
use serde_json::{json, Value};

const FSL: &str = env!("CARGO_BIN_EXE_fsl");

fn write(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_vec(value).expect("JSON fixture")).expect("write fixture");
}

fn cli(path: &Path, arguments: &[&str]) -> Output {
    Command::new(FSL)
        .arg("run")
        .arg(path)
        .args(["--format", "json"])
        .args(arguments)
        .output()
        .expect("run CLI")
}

fn document(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("one run result")
}

fn assert_owner_parity(path: &Path, overrides: &RequestOverrides<'_>, actual: &Output) {
    let mut negotiation = filament_driver::AnalyzeNegotiation::fsl().expect("FSL negotiation");
    let mut request = command::RunRequest::new(path, &mut negotiation);
    request.limits = RunLimits::default();
    request.overrides = *overrides;
    request.providers = filament_driver::run_engines(Vec::new()).expect("driver engines");
    request.options = fsl_analyze::provider::ProviderOptions::default();
    let cancel = filament_exact::Cancel::new();
    request.cancel = Some(&cancel);
    let (expected, exit) = match command::run(&mut request) {
        Ok(result) => {
            let value = match result.outcome {
                Some(outcome) => serde_json::from_slice(
                    &fsl_command::outcome_format::outcome_document_bytes(&outcome)
                        .expect("outcome bytes"),
                )
                .expect("outcome JSON"),
                None => result.value.as_value().clone(),
            };
            (value, result.exit_code)
        }
        Err(error) => (
            serde_json::from_slice(
                &fsl_command::outcome_format::outcome_document_bytes(&error.outcome_document())
                    .expect("refusal bytes"),
            )
            .expect("refusal JSON"),
            error.category().exit_code(),
        ),
    };
    assert_eq!(actual.status.code(), Some(i32::from(exit)), "{actual:?}");
    assert_eq!(document(actual), expected, "{actual:?}");
}

fn source(file: &str) -> Value {
    json!({"file":file,"authority":"test","identity":format!("canonical-run:{file}"),
        "document":"CanonicalRun","formal_revision":1})
}

const REMAINING_UNIT: &str = "language \"ix:native\" edition \"1-draft\";\nprofile v = \"filament.value.complete/v1\";\nfunction Remaining using v(total: Integer, held: Integer): Integer pure { total - held }\n";

fn remaining_call() -> Value {
    json!({"function":"Remaining","arguments":[
        {"parameter":"total","value":{"type":"integer","value":"17"}},
        {"parameter":"held","value":{"type":"integer","value":"5"}}]})
}

/// A plain run of a minimal function route returns its result: preflight, providers and the
/// request share one cancellation handle, so FSL accepts the run.
#[trace("FR-004-AC-11", "FR-004-AC-13")]
#[test]
fn plain_run_of_a_function_route_exits_zero() {
    let directory = tempfile::tempdir().expect("fixture directory");
    std::fs::write(directory.path().join("unit.fsl"), REMAINING_UNIT).expect("source fixture");
    let job = json!({"format":"native-run/1","request":{
        "models":[],"program":{"source":source("unit.fsl")},"call":remaining_call()}});
    let path = directory.path().join("run.json");
    write(&path, &job);
    let output = cli(&path, &[]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_owner_parity(&path, &RequestOverrides::default(), &output);
}

/// A supplied `value.*` setting reaches the call and each ordered item, with identical bytes
/// under `--provider-config`; a retired accounting name is refused naming `requirements`.
#[trace("FR-002-AC-27", "FR-003-AC-1")]
#[test]
fn canonical_run_value_setting_reaches_calls_and_ordered_items() {
    let directory = tempfile::tempdir().expect("fixture directory");
    std::fs::write(directory.path().join("unit.fsl"), REMAINING_UNIT).expect("source fixture");
    let call = remaining_call();
    let mut job = json!({"format":"native-run/1","request":{
        "models":[],"program":{"source":source("unit.fsl")},"call":call}});
    let path = directory.path().join("run.json");
    let values = BTreeMap::from([(Setting::ValueValueOccurrences, 0)]);
    let overrides = RequestOverrides {
        limits: Some(&values),
        ..Default::default()
    };
    let config = directory.path().join("providers.json");
    write(
        &config,
        &json!({"format":"filament.provider-config/v1","providers":[]}),
    );
    for items in [false, true] {
        if items {
            job["request"]
                .as_object_mut()
                .expect("request")
                .remove("call");
            job["request"]["items"] = json!({"selections":[{"call":call},{"call":call}]});
        }
        write(&path, &job);
        let control = cli(&path, &[]);
        assert_eq!(control.status.code(), Some(0), "{control:?}");
        let limited = cli(&path, &["--limit", "value.value_occurrences=0"]);
        assert_eq!(limited.status.code(), Some(22), "{limited:?}");
        assert_owner_parity(&path, &overrides, &limited);
        let configured = cli(
            &path,
            &[
                "--limit",
                "value.value_occurrences=0",
                "--provider-config",
                config.to_str().expect("config path"),
            ],
        );
        assert_eq!(configured.status.code(), limited.status.code());
        assert_eq!(configured.stdout, limited.stdout);
        let outcome = document(&limited);
        if items {
            let rows = outcome["items"].as_array().expect("ordered items");
            assert_eq!(rows.len(), 2, "{outcome}");
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(row["selection"], index, "{row}");
                assert!(
                    row["result"].to_string().contains("value_occurrences"),
                    "{row}"
                );
            }
        } else {
            assert!(
                outcome.to_string().contains("value_occurrences"),
                "{outcome}"
            );
        }
    }
    let retired = cli(&path, &["--limit", "accounting.work_units=0"]);
    assert_eq!(retired.status.code(), Some(20), "{retired:?}");
    let text = String::from_utf8_lossy(&retired.stdout).into_owned()
        + &String::from_utf8_lossy(&retired.stderr);
    assert!(text.contains("accounting.work_units"), "{text}");
    assert!(text.contains("requirements"), "{text}");
}

/// Plan compilation, initial-state admission and duplicate clocks use owner overrides.
#[trace("FR-002-AC-27", "FR-003-AC-1", "FR-023-AC-5")]
#[test]
fn canonical_run_overrides_reach_plan_stages_observations_accounting_and_clocks() {
    let directory = tempfile::tempdir().expect("fixture directory");
    std::fs::write(
        directory.path().join("model.json"),
        include_str!("fixtures/analyze-counter.semantic-ir.json"),
    )
    .expect("model fixture");
    std::fs::write(
        directory.path().join("initial.json"),
        include_str!("fixtures/analyze-counter-start.json"),
    )
    .expect("initial fixture");
    let model_unit = include_str!("fixtures/analyze-counter.fsl")
        .replace("filament.value.complete/v1", "filament.model.complete/v1");
    let unit = format!("{model_unit}\nverify Release using v {{ check safe claim Bounded method model_check domain M::Counter bound 2; }}\n");
    std::fs::write(directory.path().join("unit.fsl"), unit).expect("source fixture");
    let mut job = json!({"format":"native-run/1","request":{
        "models":[{"format":"semantic-ir/2.0.0","source":source("model.json")}],
        "program":{"source":source("unit.fsl")},
        "verification_plan":{"plan":"Release","initial":"initial.json","emit":true,"execute":false}}});
    let path = directory.path().join("plan.json");
    write(&path, &job);
    let control = cli(&path, &[]);
    assert_eq!(control.status.code(), Some(0), "{control:?}");
    assert_owner_parity(&path, &RequestOverrides::default(), &control);
    let stages = BTreeMap::from([(Setting::S1InputBytes, 1)]);
    let observation = BTreeMap::from([(Setting::ObservationInputBytes, 1)]);
    for (setting, overrides) in [
        (
            "s1.input_bytes=1",
            RequestOverrides {
                limits: Some(&stages),
                ..Default::default()
            },
        ),
        (
            "observation.input_bytes=1",
            RequestOverrides {
                limits: Some(&observation),
                ..Default::default()
            },
        ),
    ] {
        let actual = cli(&path, &["--limit", setting]);
        assert_eq!(actual.status.code(), Some(22), "{actual:?}");
        let outcome = document(&actual);
        assert!(
            outcome.to_string().contains("stage_limit_exceeded"),
            "{outcome}"
        );
        assert!(
            outcome
                .to_string()
                .contains(setting.split('=').next().expect("setting")),
            "{outcome}"
        );
        assert_owner_parity(&path, &overrides, &actual);
    }
    job["request"]["verification_plan"]["execute"] = json!(true);
    job["request"]["requirements"] = json!({"backend":"en-1"});
    write(&path, &job);
    job["request"]["clocks"] = json!({});
    write(&path, &job);
    let clocks_path = directory.path().join("clocks.json");
    write(&clocks_path, &json!({}));
    let clocks = serde_json::value::RawValue::from_string("{}".to_owned()).expect("clocks object");
    let duplicate = cli(
        &path,
        &["--clocks", clocks_path.to_str().expect("clocks path")],
    );
    assert_eq!(duplicate.status.code(), Some(20), "{duplicate:?}");
    assert!(
        document(&duplicate).to_string().contains("invalid-request"),
        "{duplicate:?}"
    );
    let duplicate_document = document(&duplicate);
    let message = duplicate_document["diagnostics"][0]["message"]
        .as_str()
        .expect("duplicate clocks diagnostic");
    assert!(
        message.contains("clocks") && message.contains("--clocks"),
        "{message}"
    );
    assert_owner_parity(
        &path,
        &RequestOverrides {
            clocks: Some(&clocks),
            ..Default::default()
        },
        &duplicate,
    );
}

/// String, Bytes, JsonObject and String map keys retain distinct owner wire forms.
#[trace("FR-002-AC-27", "FR-650-AC-1")]
#[test]
fn canonical_run_scalar_wire_forms_match_the_owner() {
    let directory = tempfile::tempdir().expect("fixture directory");
    std::fs::write(directory.path().join("scalars.fsl"),
        "language \"ix:native\" edition \"1-draft\";\nprofile v = \"filament.value.complete/v1\";\n\
         function StringValue using v(x: String): String pure { x }\n\
         function BytesValue using v(x: Bytes): Bytes pure { x }\n\
         function JsonValue using v(x: JsonObject): JsonObject pure { x }\n\
         function MapValue using v(x: Map<String, Int[0, 9]>[0, 2]): Map<String, Int[0, 9]>[0, 2] pure { x }\n")
        .expect("source fixture");
    let path = directory.path().join("scalars.json");
    let entry = |key, value| {
        json!({"key":{"type":"string","value":key},
        "value":{"type":"integer","value":value}})
    };
    for (function, input, expected) in [
        (
            "StringValue",
            json!({"type":"string","value":"e\u{0301}"}),
            json!({"type":"string","value":"e\u{0301}"}),
        ),
        (
            "BytesValue",
            json!({"type":"bytes","value":"00ff"}),
            json!({"type":"bytes","value":"00ff"}),
        ),
        (
            "JsonValue",
            json!({"type":"json_object","value":"{\"a\":1}"}),
            json!({"type":"json_object","value":"{\"a\":1}"}),
        ),
        (
            "MapValue",
            json!({"type":"map","entries":[entry("b", "2"),entry("a", "1")]}),
            json!({"type":"map","entries":[entry("a", "1"),entry("b", "2")]}),
        ),
    ] {
        write(
            &path,
            &json!({"format":"native-run/1","request":{
            "models":[],"program":{"source":source("scalars.fsl")},
            "call":{"function":function,"arguments":[{"parameter":"x","value":input}]}}}),
        );
        let actual = cli(&path, &[]);
        assert_eq!(actual.status.code(), Some(0), "{function}: {actual:?}");
        assert_eq!(
            document(&actual)["result"]["value"],
            expected,
            "{function}: {actual:?}"
        );
        assert_owner_parity(&path, &RequestOverrides::default(), &actual);
    }
}
