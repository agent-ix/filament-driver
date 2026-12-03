// SPDX-License-Identifier: AGPL-3.0-or-later
//! Specialized Runtime qualification through the actual production Driver host.

use ix_trace_rs::trace;
use serde_json::Value;
use xtask::qualification::specialized_test_fixture::SpecializedFixture;

fn assert_packet(fixture: &SpecializedFixture) {
    use xtask::qualify::NativeAnalysis;
    let host = filament_driver::qualification::DriverAnalysis;
    let direct = host.run_specialized(
        &fixture.request_path(),
        fsl_command::command::RunLimits::default(),
        &fsl_command::command::RequestOverrides::default(),
        &filament_exact::Cancel::new(),
    );
    let (exit, bytes) = match direct {
        Ok(result) => {
            assert!(
                result.outcome.is_none(),
                "specialized success has no fabricated lifecycle outcome"
            );
            (result.exit_code, result.value.to_bytes().unwrap())
        }
        Err(error) => {
            let document = error.outcome_document(fsl_replay::Operation::Execute);
            (
                document.category().exit_code(),
                document.to_bytes().unwrap(),
            )
        }
    };
    assert_eq!(exit, fixture.expected_exit());
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        fixture.expected()
    );
    let qualified = fixture.execute(Some(&host)).unwrap();
    assert_eq!(qualified.outcome.code, 0, "{}", qualified.outcome.stdout);
    assert_eq!(
        qualified.outputs["V1-TOOL-004-specialized"], bytes,
        "direct and shared executions retain identical complete public bytes"
    );
}

fn assert_comparison_failure(fixture: &SpecializedFixture) {
    let execution = fixture
        .execute(Some(&filament_driver::qualification::DriverAnalysis))
        .unwrap();
    let report: Value = serde_json::from_str(&execution.outcome.stdout).unwrap();
    assert_eq!(
        report["capabilities"][0]["vectors"][0]["outcome"], "failed",
        "{}",
        execution.outcome.stdout
    );
}

#[test]
#[trace("FSL-FR-350-AC-38", "FSL-FR-350-AC-41", "FSL-FR-567-AC-13")]
fn model_trace_retains_four_inc_witness_coverage_provenance_and_real_bound_refusal() {
    assert_packet(&SpecializedFixture::packet("014", false));
    assert_packet(&SpecializedFixture::packet("014", true));
    let mut zero_trace = SpecializedFixture::packet("014", false);
    zero_trace.change_request(
        "/request/model_based_test/max_trace_length",
        serde_json::json!(0),
    );
    let mut expected = SpecializedFixture::packet("014", true).expected();
    expected["diagnostics"][0]["details"]["path"] =
        serde_json::json!("/model_based_test/max_trace_length");
    expected["diagnostics"][0]["message"] = serde_json::json!(
        "invalid model_based_test request member /model_based_test/max_trace_length: invalid-value"
    );
    zero_trace.replace_expected(expected, 20);
    assert_packet(&zero_trace);
    for (pointer, value) in [
        (
            "/model_based_test/counterexample/prefix/0/transition/operation",
            serde_json::json!("ix://test/counters/Counter/reset"),
        ),
        ("/model_based_test/provenance/seed", serde_json::json!("8")),
    ] {
        let mut fixture = SpecializedFixture::packet("014", false);
        fixture.change_expected(pointer, value);
        assert_comparison_failure(&fixture);
    }
}

#[test]
#[trace("FSL-FR-350-AC-37")]
fn initial_files_must_be_listed_even_when_their_original_bytes_exist() {
    for number in ["014", "017"] {
        let mut fixture = SpecializedFixture::packet(number, false);
        fixture.unlist_file(&format!("run-{number}-start.json"));
        let execution = fixture
            .execute(Some(&filament_driver::qualification::DriverAnalysis))
            .unwrap();
        let report: Value = serde_json::from_str(&execution.outcome.stdout).unwrap();
        let actual = &report["capabilities"][0]["vectors"][0]["actual"];
        assert_eq!(
            actual["cause"], "corpus-decode",
            "{}",
            execution.outcome.stdout
        );
        assert_eq!(actual["pointer"], "/request");
        assert!(execution.outputs.is_empty());
    }
}

#[test]
#[trace("FSL-FR-350-AC-37")]
fn duplicate_and_malformed_requests_are_ingress_failures() {
    for bytes in [
        b"{".as_slice(),
        br#"{"format":"native-run/1","request":{},"request":{}}"#.as_slice(),
    ] {
        let fixture = SpecializedFixture::new();
        fixture.replace_request_bytes(bytes);
        match fixture.execute(Some(&filament_driver::qualification::DriverAnalysis)) {
            Err(error) => assert_eq!(error.exit_code(), 2),
            Ok(execution) => {
                let report: Value = serde_json::from_str(&execution.outcome.stdout).unwrap();
                assert_eq!(
                    report["capabilities"][0]["vectors"][0]["actual"]["cause"],
                    "corpus-decode"
                );
                assert!(execution.outputs.is_empty());
            }
        }
    }
}

#[test]
#[trace("FSL-FR-350-AC-39", "FSL-FR-350-AC-41", "FSL-FR-567-AC-13")]
fn release_executes_complete_model_based_plan_and_real_string_seed_refusal() {
    assert_packet(&SpecializedFixture::packet("017", false));
    assert_packet(&SpecializedFixture::packet("017", true));
    let mut fixture = SpecializedFixture::packet("017", false);
    fixture.change_expected(
        "/verification_plan/dispositions/safe/status",
        serde_json::json!("tested"),
    );
    assert_comparison_failure(&fixture);
}

#[test]
#[trace("FSL-FR-350-AC-39", "FSL-FR-567-AC-13", "FSL-FR-753-AC-5")]
fn negotiated_method_reaches_the_real_host_and_retains_the_entire_native_value() {
    use xtask::qualify::NativeAnalysis;
    let fixture = SpecializedFixture::packet("014", false);
    fixture.append_program(concat!(
        "profile tp = \"filament.temporal.infinite-trace/v1\";\n",
        "temporal NeverNegotiated using tp over (c: M::Counter) clock \"model-steps\" on origin { always holds(false) }\n",
        "verify Callback using v { check selected claim NeverNegotiated method model_check domain M::Counter bound 1; }\n"
    ));
    let mut request = fixture.request();
    request["request"]
        .as_object_mut()
        .unwrap()
        .remove("model_based_test");
    request["request"]["verification_plan"] =
        serde_json::json!({"plan":"Callback","initial":"run-014-start.json"});
    request["request"]["requirements"] = serde_json::json!({"backend":"en-1"});
    fixture.replace_request_bytes(&serde_json::to_vec(&request).unwrap());
    let host = filament_driver::qualification::DriverAnalysis;
    let direct = host
        .run_specialized(
            &fixture.request_path(),
            fsl_command::command::RunLimits::default(),
            &fsl_command::command::RequestOverrides::default(),
            &filament_exact::Cancel::new(),
        )
        .unwrap();
    assert!(direct.outcome.is_none());
    let actual = direct.value.as_value();
    let selected = &actual["verification_plan"]["dispositions"]["selected"];
    assert_eq!(selected["method"], "model_check");
    assert_eq!(
        selected["status"], "refuted",
        "false is refuted at the initial state by the selected negotiated engine"
    );
    assert_eq!(selected["evidence"], "refutation");
    assert_eq!(direct.exit_code, 22);
    // The original independent model-test oracle deliberately stays unchanged:
    // this input control proves full native transport, not a new golden result.
    let shared = fixture.execute(Some(&host)).unwrap();
    let report: Value = serde_json::from_str(&shared.outcome.stdout).unwrap();
    let vector = &report["capabilities"][0]["vectors"][0];
    assert_eq!(vector["outcome"], "failed");
    assert_eq!(&vector["actual"], actual);
}

#[test]
#[trace("FSL-FR-350-AC-40", "FSL-FR-350-AC-41", "FSL-FR-567-AC-13")]
fn synthesis_preserves_complete_independent_value_and_document_bytes() {
    assert_packet(&SpecializedFixture::new());
    assert_packet(&SpecializedFixture::packet("019", true));
}

#[test]
#[trace("FSL-FR-350-AC-41")]
fn synthesis_nested_candidate_mutation_is_a_comparison_failure() {
    let mut fixture = SpecializedFixture::new();
    fixture.change_expected_candidate("8");
    assert_comparison_failure(&fixture);
}
