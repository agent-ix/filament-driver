// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native analysis qualification through the production Driver host.

use ix_trace_rs::trace;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const COUNTER: &str = "language \"ix:native\" edition \"1-draft\";\nprofile v = \"filament.value.complete/v1\";\nfunction digits using v(x: Int[0,9], y: Int[0,9]): Integer pure { x * 10 + y }\n";

struct Fixture {
    _temp: TempDir,
    _fspec_temp: TempDir,
    corpus: PathBuf,
    fspec: PathBuf,
    value: Value,
}

fn fspec_repository() -> TempDir {
    xtask::published_fspec::directory("proposals/")
}

impl Fixture {
    fn new(subject: &str, operation: &str, source: &str, expected: Value) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let corpus = temp.path().join("corpus");
        let fspec_temp = fspec_repository();
        let fspec = fspec_temp.path().to_path_buf();
        fs::create_dir_all(corpus.join("inputs")).unwrap();
        fs::write(corpus.join("inputs/unit.native"), source).unwrap();
        let value = json!({
            "contract_version":"filament.conformance-corpus/v1",
            "vectors":[{"id":"V1-TOOL-004-operation", "capability_id":"V1-TOOL-004", "class":"positive", "subject":{"consumer_type":subject,"operation":operation}, "applicability":{"consumer_types":[subject]}, "input":{"files":[{"kind":"source","path":"inputs/unit.native"}]}, "expected":expected}],
            "results":[], "coverage":{"primary":[{"capability_id":"V1-TOOL-004","applicability":{"consumer_types":[subject],"semantic_profiles":["filament.value.complete/v1"]}}],"criteria_rollups":[],"consumer_rollups":[]}
        });
        Self {
            _temp: temp,
            _fspec_temp: fspec_temp,
            corpus,
            fspec,
            value,
        }
    }

    fn write(&self) {
        fs::write(
            self.corpus.join("complete-v1.json"),
            quire_canonical::to_vec(&self.value, quire_canonical::Limits::new(1024 * 1024))
                .unwrap(),
        )
        .unwrap();
    }

    fn file(&mut self, kind: &str, path: &str, bytes: &[u8]) {
        fs::write(self.corpus.join(path), bytes).unwrap();
        self.value["vectors"][0]["input"]["files"]
            .as_array_mut()
            .unwrap()
            .push(json!({"kind":kind,"path":path}));
    }

    fn execute(&self, extra: &[&str]) -> xtask::qualification::Execution {
        self.write();
        let mut args = vec![
            OsString::from("--corpus"),
            self.corpus.clone().into_os_string(),
        ];
        args.extend(extra.iter().map(OsString::from));
        qualify(&self.fspec, args).expect("the fixture corpus is valid")
    }

    fn run_call(&mut self, arguments: Value, accounting: Value) {
        self.file(
            "call",
            "inputs/call.json",
            &serde_json::to_vec(
                &json!({"function":"digits", "arguments":arguments,"accounting":accounting}),
            )
            .unwrap(),
        );
    }
}

/// Qualification as the command runs it, with few generated parity units,
/// because these tests assert nothing about them.
fn qualify(
    fspec: &Path,
    operands: Vec<OsString>,
) -> xtask::error::Result<xtask::qualification::Execution> {
    filament_driver::qualification::qualify(&xtask::qualify::QualifyInputs {
        fspec: fspec.to_path_buf(),
        operands,
        matrix: None,
        parity: None,
        parity_count: Some(8),
    })
}

fn report(execution: &xtask::qualification::Execution) -> Value {
    serde_json::from_str(&execution.outcome.stdout).unwrap()
}

fn native_monitor_fixture(expected: Value, request_path: &str, request: &[u8]) -> Fixture {
    // Exact FSpec 6576ea7fa4210f5c634af838b717425726a80d5a RUN002 packet;
    // its positive entry is unchanged from eebe979716d9e5cff53b7069e7a885a34949c727.
    // Keep its normative record-1 event and absent finite ledger unchanged;
    // the packet records the outstanding producer/schema disagreements.
    let mut fixture = Fixture::new(
        "runtime",
        "run",
        include_str!("../fixtures/native-monitor-run002/run-002.native"),
        json!({"disposition":"value", "value":expected}),
    );
    fs::rename(
        fixture.corpus.join("inputs/unit.native"),
        fixture.corpus.join("inputs/run-002.native"),
    )
    .unwrap();
    fixture.value["vectors"][0]["id"] = json!("V1-RUN-002-positive");
    fixture.value["vectors"][0]["capability_id"] = json!("V1-RUN-002");
    fixture.value["vectors"][0]["input"]["files"][0]["path"] =
        json!("inputs/run-002.native");
    fixture.value["coverage"]["primary"][0]["capability_id"] = json!("V1-RUN-002");
    fixture.value["coverage"]["primary"][0]["applicability"]["semantic_profiles"] =
        json!(["filament.temporal.event-position.false-extension/v1"]);
    for (kind, path, bytes) in [
        (
            "model",
            "inputs/run-002-model.json",
            include_bytes!("../fixtures/native-monitor-run002/run-002-model.json").as_slice(),
        ),
        (
            "object-context",
            "inputs/run-002-s0.json",
            include_bytes!("../fixtures/native-monitor-run002/run-002-s0.json").as_slice(),
        ),
        (
            "object-context",
            "inputs/run-002-s1.json",
            include_bytes!("../fixtures/native-monitor-run002/run-002-s1.json").as_slice(),
        ),
        (
            "object-context",
            "inputs/run-002-s2.json",
            include_bytes!("../fixtures/native-monitor-run002/run-002-s2.json").as_slice(),
        ),
    ] {
        fixture.file(kind, path, bytes);
    }
    fixture.file("input", request_path, request);
    fixture
}

#[test]
#[trace("FSL-FR-350-AC-32")]
fn native_monitor_batch_matches_independent_complete_run002_positive() {
    let packet: Value = serde_json::from_slice(include_bytes!(
        "../fixtures/native-monitor-run002/run-002-expected.json"
    ))
    .unwrap();
    let expected = packet["positive"]["value"].clone();
    assert_eq!(expected["events"][1]["record"], 1);
    assert!(expected["summary"].get("ledger").is_none());
    let mut fixture = native_monitor_fixture(
        expected,
        "inputs/run-002-positive-monitor.json",
        include_bytes!("../fixtures/native-monitor-run002/run-002-positive-monitor.json"),
    );
    fixture.file(
        "bytes",
        "inputs/run-002-records.jsonl",
        include_bytes!("../fixtures/native-monitor-run002/run-002-records.jsonl"),
    );

    let execution = fixture.execute(&["--capability", "V1-RUN-002"]);
    assert_eq!(
        report(&execution)["counts"]["passed"],
        1,
        "{}",
        execution.outcome.stdout
    );
    let actual: Value =
        serde_json::from_slice(&execution.outputs["V1-RUN-002-positive"]).unwrap();
    assert_eq!(actual, packet["positive"]["value"]);
}

#[test]
#[trace("FSL-FR-350-AC-35")]
fn native_monitor_batch_retains_independent_bad_snapshot_admission_document() {
    let packet: Value = serde_json::from_slice(include_bytes!(
        "../fixtures/native-monitor-run002/run-002-expected.json"
    ))
    .unwrap();
    let mut fixture = native_monitor_fixture(
        packet["native_bad_snapshot"]["value"].clone(),
        "inputs/run-002-bad-snapshot-monitor.json",
        include_bytes!("../fixtures/native-monitor-run002/run-002-bad-snapshot-monitor.json"),
    );
    fixture.value["vectors"][0]["id"] = json!("V1-RUN-002-bad-snapshot");
    fixture.value["vectors"][0]["class"] = json!("refusal");
    fixture.file(
        "bytes",
        "inputs/run-002-bad-snapshot-records.jsonl",
        include_bytes!("../fixtures/native-monitor-run002/run-002-bad-snapshot-records.jsonl"),
    );
    fixture.file(
        "object-context",
        "inputs/run-002-bad-snapshot.json",
        include_bytes!("../fixtures/native-monitor-run002/run-002-bad-snapshot.json"),
    );

    let execution = fixture.execute(&["--capability", "V1-RUN-002"]);
    assert_eq!(
        report(&execution)["counts"]["passed"],
        1,
        "{}",
        execution.outcome.stdout
    );
    let actual: Value =
        serde_json::from_slice(&execution.outputs["V1-RUN-002-bad-snapshot"]).unwrap();
    assert_eq!(actual, packet["native_bad_snapshot"]["value"]);
    let event = &actual["events"][1];
    assert_eq!(event["record"], 1);
    assert_eq!(event["position"], 0);
    assert_eq!(event["disposition"]["operation"], "monitor");
    assert_eq!(event["disposition"]["last_stage"], "S6a");
    assert_eq!(event["disposition"]["category"], "refusal");
    assert_eq!(event["disposition"]["diagnostics"][0]["code"], "wrong_snapshot");
    assert_eq!(
        event["disposition"]["diagnostics"][0]["cause"],
        "wrong-observation"
    );
    assert_eq!(actual["summary"]["records"], 2);
    assert_eq!(actual["summary"]["refused"], 1);
    assert_eq!(
        actual["summary"]["clauses"][0]["settlement"],
        json!({"step":"1","trigger":"finish"})
    );
}

fn native_analysis_fixture(refusal: bool) -> Fixture {
    // Registry metadata comes from the public backend descriptors. Semantic
    // expectations below are authored independently of an analysis result.
    let engines = fsl_analyze::analyze::Engines::fsl_with_reference_hybrid().unwrap();
    let mut registry: Vec<Value> = engines
        .tools()
        .map(|(descriptor, tool)| {
            json!({
                "backend": descriptor.id().as_str(),
                "tool": {"name": tool.name(), "version": tool.version()}
            })
        })
        .collect();
    registry.sort_by(|a, b| a["backend"].as_str().cmp(&b["backend"].as_str()));
    let expected = json!({"disposition":"value", "value":{
        "format":"filament-outcome/1", "operation":"analyze",
        "category":if refusal { "refusal" } else { "success" },
        "last_stage":"S4", "artifacts":[], "diagnostics":[], "result":null,
        "items":if refusal { json!([{
            "request_index":0, "claim_name":"Missing", "request":null,
            "category":"refusal", "record":{
                "diagnostic":{"code":"invalid_capability", "cause":"unknown-claim", "detail":{"name":"Missing"}},
                "settled_by":"disposition"
            }
        }]) } else { json!([]) },
        "aggregate":if refusal { json!({"status":"incomplete", "gaps":[{"request_index":0,"reason":"not-proved","result":"invalid-request"}]}) }
            else { json!({"status":"complete", "gaps":[]}) },
        "registry":registry
    }});
    let mut fixture = Fixture::new("runtime", "analyze", COUNTER, expected);
    if refusal {
        fixture.value["vectors"][0]["class"] = json!("refusal");
    }
    fixture.file("input", "inputs/analyze.json", &serde_json::to_vec(&json!({
        "format":"native-analyze/1", "request":{
            "program":{"source":{"authority":"agent-ix", "identity":"qualification/analyze", "document":"unit", "formal_revision":1, "file":"unit.native"}},
            "items":if refusal { json!([{"claim":"Missing"}]) } else { json!([]) }
        }
    })).unwrap());
    fixture
}

#[test]
#[trace("FSL-FR-350-AC-27", "FSL-FR-567-AC-9", "FSL-FR-567-AC-12")]
fn native_analysis_matches_independent_complete_success_and_nested_refusal() {
    for refusal in [false, true] {
        let mut fixture = native_analysis_fixture(refusal);
        let execution = fixture.execute(&[]);
        assert_eq!(
            report(&execution)["counts"]["passed"],
            1,
            "{}",
            execution.outcome.stdout
        );
        let actual: Value =
            serde_json::from_slice(&execution.outputs["V1-TOOL-004-operation"]).unwrap();
        assert_eq!(actual, fixture.value["vectors"][0]["expected"]["value"]);
        assert!(actual["result"].is_null());
        if refusal {
            assert_eq!(actual["diagnostics"], json!([]));
            for (pointer, wrong) in [
                ("/items/0/record/diagnostic/code", json!("planted")),
                ("/items/0/record/diagnostic/cause", json!("planted")),
                ("/items/0/record/diagnostic/detail/name", json!("other")),
                ("/items/0/request_index", json!(1)),
                ("/aggregate/status", json!("complete")),
                ("/registry/0/tool/version", json!("planted")),
            ] {
                let mut expected = actual.clone();
                *expected.pointer_mut(pointer).unwrap() = wrong;
                fixture.value["vectors"][0]["expected"]["value"] = expected;
                let failed = fixture.execute(&[]);
                let row = &report(&failed)["capabilities"][0]["vectors"][0];
                assert_eq!(
                    row["outcome"], "failed",
                    "{pointer}: {}",
                    failed.outcome.stdout
                );
                assert_eq!(row["actual"], actual);
            }
            for (member, wrong) in [
                ("axes", json!({"truth":"true","settlement":"closed-scope"})),
                ("witness", json!({"identity":"invented"})),
            ] {
                let mut expected = actual.clone();
                expected["items"][0][member] = wrong;
                fixture.value["vectors"][0]["expected"]["value"] = expected;
                let failed = fixture.execute(&[]);
                assert_eq!(
                    report(&failed)["capabilities"][0]["vectors"][0]["outcome"],
                    "failed"
                );
            }
        }
    }
}

#[test]
#[trace("FSL-FR-350-AC-27", "FSL-FR-567-AC-9", "FSL-FR-567-AC-12")]
fn native_analysis_rejects_unlisted_dependencies_modes_and_malformed_requests() {
    for member in ["program", "models", "documents"] {
        for reference in ["missing.json", "../outside.json", "/etc/hostname"] {
            let fixture = native_analysis_fixture(false);
            let path = fixture.corpus.join("inputs/analyze.json");
            let mut request: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            match member {
                "program" => request["request"]["program"]["source"]["file"] = json!(reference),
                "models" => {
                    request["request"]["models"] =
                        json!([{"format":"semantic-ir/2.0.0","source":{"file":reference}}])
                }
                "documents" => request["request"]["documents"] = json!([{"file":reference}]),
                _ => unreachable!(),
            }
            fs::write(path, serde_json::to_vec(&request).unwrap()).unwrap();
            let failed = fixture.execute(&[]);
            assert_eq!(
                report(&failed)["capabilities"][0]["vectors"][0]["outcome"],
                "tool-failure",
                "{member}/{reference}: {}",
                failed.outcome.stdout
            );
        }
    }
    for other in [
        b"{broken".as_slice(),
        br#"{"format":"native-analyze/1","request":{}}"#,
        br#"{"format":"native-run/1","request":{}}"#,
    ] {
        let mut fixture = native_analysis_fixture(false);
        fixture.file("input", "inputs/other.json", other);
        let failed = fixture.execute(&[]);
        assert_eq!(
            report(&failed)["capabilities"][0]["vectors"][0]["outcome"],
            "tool-failure",
            "{}",
            failed.outcome.stdout
        );
    }
    let mut fixture = native_analysis_fixture(false);
    fixture.run_call(json!([]), json!({}));
    let failed = fixture.execute(&[]);
    assert_eq!(
        report(&failed)["capabilities"][0]["vectors"][0]["outcome"],
        "tool-failure"
    );

    let fixture = native_analysis_fixture(false);
    fs::remove_file(fixture.corpus.join("inputs/unit.native")).unwrap();
    let failed = fixture.execute(&[]);
    assert_eq!(
        report(&failed)["capabilities"][0]["vectors"][0]["outcome"],
        "tool-failure"
    );
}

#[test]
#[trace("FSL-FR-350-AC-27", "FSL-FR-567-AC-9", "FSL-FR-567-AC-12")]
fn native_analysis_preserves_caller_limits() {
    let fixture = native_analysis_fixture(false);
    let limited = fixture.execute(&["--limit", "s3.nodes=0"]);
    let report = report(&limited);
    let vector = &report["capabilities"][0]["vectors"][0];
    assert_eq!(
        vector["outcome"], "incomplete",
        "{}",
        limited.outcome.stdout
    );
    assert_eq!(vector["actual"]["category"], "incomplete");
}

#[test]
#[trace("FSL-FR-567-AC-9", "FSL-FR-567-AC-12", "FSL-FR-352-AC-3")]
fn native_analysis_host_keeps_full_assembly_and_same_build_subject_version() {
    let fixture = native_analysis_fixture(false);
    fixture.write();
    let mut inputs = xtask::qualify::QualifyInputs {
        fspec: fixture.fspec.clone(),
        operands: vec!["--corpus".into(), fixture.corpus.clone().into_os_string()],
        matrix: None,
        parity: None,
        parity_count: Some(3),
    };
    let passed = filament_driver::qualification::qualify(&inputs).unwrap();
    let document = report(&passed);
    assert_eq!(passed.outcome.code, 0, "{}", passed.outcome.stdout);
    assert_eq!(document["fsl_version"], filament_spec_language::VERSION);
    assert_eq!(document["parts"].as_array().unwrap().len(), 3);
    assert_eq!(document["parts"][0]["part"], "corpus");
    assert_eq!(document["parts"][1]["part"], "lifecycle-matrix");
    assert_eq!(document["parts"][2]["part"], "parity");

    inputs.matrix = Some(
        fsl_conformance::lifecycle_matrix()
            .iter()
            .map(|cell| match cell {
                fsl_conformance::MatrixCell::Case(case)
                    if case.verb == fsl_conformance::Verb::Check
                        && case.kind == fsl_conformance::OutcomeKind::Refusal =>
                {
                    fsl_conformance::MatrixCell::Case(fsl_conformance::MatrixCase {
                        expected_exit: 21,
                        ..*case
                    })
                }
                other => *other,
            })
            .collect(),
    );
    let failed = filament_driver::qualification::qualify(&inputs).unwrap();
    let document = report(&failed);
    assert_eq!(failed.outcome.code, 1, "{}", failed.outcome.stdout);
    assert_eq!(document["parts"][0]["result"], "passed");
    assert_eq!(
        document["parts"][1]["failures"],
        json!(["lifecycle-matrix/check/refusal"])
    );

    inputs.matrix = None;
    let fault = fsl_conformance::FaultInjectingBackend;
    let interpreter = fsl_eval::execution::Interpreter;
    inputs.parity = Some(xtask::qualify::ParityTestOverride {
        reference: &fault,
        backends: vec![(
            filament_eval::ExecutionBackendChoice::Jit,
            &interpreter,
            None,
        )],
    });
    let failed = filament_driver::qualification::qualify(&inputs).unwrap();
    let document = report(&failed);
    assert_eq!(failed.outcome.code, 1, "{}", failed.outcome.stdout);
    assert_eq!(document["parts"][0]["result"], "passed");
    assert_eq!(document["parts"][2]["result"], "failed");
    assert!(document["parts"][2]["failures"]
        .as_array()
        .unwrap()
        .iter()
        .any(|failure| {
            failure.as_str().is_some_and(|failure| {
                failure.contains("parity/jit") && failure.contains("ReferenceFault")
            })
        }));
}

#[test]
#[ignore = "requires FSL_ANALYZE_CONFORMANCE_FSPEC pointing to a materialized FSpec checkout"]
#[trace("FSL-FR-350-AC-27")]
fn native_analysis_external_protocol_oracles_and_item_mutations() {
    let fspec = PathBuf::from(
        std::env::var_os("FSL_ANALYZE_CONFORMANCE_FSPEC").expect("explicit FSpec checkout"),
    );
    xtask::qualification::native_analysis_controls::assert_protocol_oracles(
        &fspec,
        &filament_driver::qualification::DriverAnalysis,
    );
}
