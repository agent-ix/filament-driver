// SPDX-License-Identifier: AGPL-3.0-or-later
//! Specialized Runtime qualification through the actual production Driver host.

use ix_trace_rs::trace;
use serde_json::Value;
use xtask::qualification::specialized_test_fixture::PickFixture;

#[test]
#[trace("FSL-FR-350-AC-40", "FSL-FR-350-AC-41", "FSL-FR-567-AC-13")]
fn synthesis_preserves_complete_independent_value_and_document_bytes() {
    let fixture = PickFixture::new();
    let execution = fixture
        .execute(Some(&filament_driver::qualification::DriverAnalysis))
        .unwrap();
    assert_eq!(execution.outcome.code, 0, "{}", execution.outcome.stdout);
    let actual: Value =
        serde_json::from_slice(&execution.outputs["V1-TOOL-004-specialized"]).unwrap();
    assert_eq!(actual, fixture.expected());
    assert_eq!(
        execution.outputs,
        fixture
            .execute(Some(&filament_driver::qualification::DriverAnalysis))
            .unwrap()
            .outputs
    );
}

#[test]
#[trace("FSL-FR-350-AC-41")]
fn synthesis_nested_candidate_mutation_is_a_comparison_failure() {
    let mut fixture = PickFixture::new();
    fixture.change_expected_candidate("8");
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
