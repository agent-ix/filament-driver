// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned function E-9 dispatch controls.

use std::num::NonZeroU64;
use std::time::Duration;

use filament_contract_codegen::WitnessDecodeLimits;
use filament_contract_codegen::replay::function::{
    FunctionSourceObservation, LockedSource, ReplayClocks, ReplayInputs, ReplayPackage,
};
use filament_contract_codegen::{
    HarnessSymbol, KaniObligationHarness, KaniObligationIdentity, ModuleSymbol, ObligationKind,
    ProofCeilings,
};
use filament_contract_model::{ClauseId, ClauseRef, RequirementRef, SourceSpan};
use filament_driver::{FunctionReplayIntakeError, ReplayE9Result, replay_falsified_function_e9};
use filament_exact::{CancelCause, ValueLimits};
use filament_semantic_value::value_path::{InvocationDocumentRef, ObservationIdentity};
use fsl_foundation::budget::{OutputAdmission, OutputAdmissionLimits};
use fsl_replay_base::bounds::ReplayLimits;
use ix_trace_rs::trace;
use serde_json::json;

#[path = "common/units.rs"]
mod units;

fn identity() -> KaniObligationIdentity {
    let source_span: SourceSpan = serde_json::from_value(json!({
        "start": {"source": {"document": "function-replay", "revision": 1}, "line": 1, "column": 1, "byte_offset": 0},
        "end": {"source": {"document": "function-replay", "revision": 1}, "line": 1, "column": 2, "byte_offset": 1}
    }))
    .unwrap();
    KaniObligationIdentity {
        ceilings: ProofCeilings {
            memory_bytes: NonZeroU64::new(1_048_576).unwrap(),
            wall_clock: Duration::from_secs(1),
        },
        kind: ObligationKind::Postcondition,
        clause: ClauseRef::new(
            RequirementRef::parse("test/function-replay", "FR-009", 1).unwrap(),
            ClauseId::new("falsified").unwrap(),
        ),
        source_span,
        oracles: Vec::new(),
        module_symbol: ModuleSymbol::try_from("function_replay").unwrap(),
        harness_symbol: HarnessSymbol::try_from("function_counterexample").unwrap(),
        contract_symbol: Some("f".to_owned()),
        subject_path: Some("crate::f".to_owned()),
        arguments: Vec::new(),
        results: Vec::new(),
        solver: filament_contract_codegen::kani::abi::KaniSolver::Cadical,
        unwind: filament_contract_codegen::kani::abi::KaniUnwind::Explicit(2),
        options: Vec::new(),
        witness_options: Vec::new(),
    }
}

fn harness(identity: &KaniObligationIdentity) -> KaniObligationHarness {
    KaniObligationHarness {
        identity: identity.clone(),
        rust: filament_contract_codegen::core::artifact::Artifact::new(
            "generated.rs",
            "#[kani::proof] fn function_counterexample() {}",
        ),
        record: filament_contract_codegen::core::artifact::Artifact::new(
            "obligation.json",
            serde_json::to_string(identity).unwrap(),
        ),
    }
}

fn prepared_function() -> (
    ReplayPackage,
    KaniObligationHarness,
    String,
    units::RequestOwner,
) {
    let invocation = InvocationDocumentRef {
        authority: "driver".to_owned(),
        identity: "invocation".to_owned(),
        revision_namespace: "fixture".to_owned(),
        revision: "1".to_owned(),
    };
    let observation = ObservationIdentity {
        authority: "driver".to_owned(),
        identity: "pre".to_owned(),
    };
    let observation = FunctionSourceObservation {
        identity: observation,
        invocation_document: json!({
            "format": "filament.state.invocation/v1",
            "identity": {"authority": "driver", "identity": "invocation"},
            "context": "test", "operation": "f", "self": null,
            "pre": {"identity": {"authority": "driver", "identity": "pre"}},
            "post": {"identity": {"authority": "driver", "identity": "post"}},
            "parameters": {}, "result": null, "created": [], "deleted": []
        })
        .to_string()
        .into_bytes(),
        pre_snapshot_document: json!({
            "format": "filament.state.snapshot/v1",
            "identity": {"authority": "driver", "identity": "pre"},
            "observation": "pre", "populations": []
        })
        .to_string()
        .into_bytes(),
    };
    let limits = ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    };
    let owner = units::RequestOwner::new(limits, filament_exact::StorageClass::Workspace, u64::MAX);
    let inputs = ReplayInputs {
        decode_limits: WitnessDecodeLimits {
            bytes: 16_384,
            values: 16,
        },
        package_name: "function-replay".to_owned(),
        source: LockedSource {
            authority: "driver".to_owned(),
            identity: "function-replay".to_owned(),
            bytes: b"language \"ix:native\" edition \"1-draft\";\nprofile v = \"filament.value.complete/v1\";\nfunction f using v(): Boolean pure { false }\n".to_vec(),
        },
        invocation,
        function_observation: Some(observation),
        dependencies: Vec::new(),
        bounds: std::sync::Arc::new(owner.bounds.clone()),
        storage: std::sync::Arc::new(owner.storage.clone()),
        stage_limits: fsl_replay::StageLimits::default(),
        supplied_limits: None,
        declared_domains: Vec::new(),
        replay_limits: ReplayLimits::default(),
        clocks: ReplayClocks::default(),
    };
    let identity = identity();
    let package = ReplayPackage::new(inputs, "f")
        .unwrap()
        .with_kani_identity(&identity)
        .unwrap();
    let transcript = format!(
        "/// Test generated for harness `{}::{}`\n\
         /// Check for `assertion`: \"false\"\n\
         #[test]\nfn kani_concrete_playback_run_0() {{\n\
             let concrete_vals: Vec<Vec<u8>> = vec![];\n\
             kani::concrete_playback_run(concrete_vals, check);\n}}\n",
        identity.module_symbol.as_str(),
        identity.harness_symbol.as_str()
    );
    (package, harness(&identity), transcript, owner)
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn function_dispatch_calls_fsl_and_preserves_caller_cancellation() {
    let (package, harness, transcript, owner) = prepared_function();
    owner.cancel.cancel(CancelCause::Requested);
    let mut output = OutputAdmission::new(OutputAdmissionLimits {
        projected_nodes: 1_000_000,
    });
    let result = replay_falsified_function_e9(
        &filament_contract_codegen::KaniRunOutcome::Falsified {
            counterexample: transcript,
        },
        &harness.rust.path,
        &harness,
        &package,
        WitnessDecodeLimits {
            bytes: 16_384,
            values: 16,
        },
        WitnessDecodeLimits {
            bytes: 16_384,
            values: 16,
        },
        &mut output,
    );
    assert!(matches!(
        &result,
        Err(FunctionReplayIntakeError::Replay(ref refusal))
            if matches!(refusal.as_ref(), fsl_replay::ReplayRefusal::Stopped(record)
            if record.cause == fsl_foundation::stop_record::StopCause::Cancelled
            )
    ));
    assert!(!matches!(&result, Ok(ReplayE9Result::Function(_))));

    let mut output = OutputAdmission::new(OutputAdmissionLimits {
        projected_nodes: 1_000_000,
    });
    let (package, harness, transcript, _owner) = prepared_function();
    let result = replay_falsified_function_e9(
        &filament_contract_codegen::KaniRunOutcome::Falsified {
            counterexample: transcript,
        },
        &harness.rust.path,
        &harness,
        &package,
        WitnessDecodeLimits {
            bytes: 16_384,
            values: 16,
        },
        WitnessDecodeLimits {
            bytes: 16_384,
            values: 16,
        },
        &mut output,
    );
    assert!(
        matches!(result, Ok(ReplayE9Result::Function(_))),
        "{result:?}"
    );
}

#[trace("FR-024-AC-79", "TC-017")]
#[test]
fn function_intake_rejects_trailing_transcript_data_and_applies_both_bounds() {
    let (package, harness, transcript, _owner) = prepared_function();
    let limits = WitnessDecodeLimits {
        bytes: 16_384,
        values: 16,
    };
    let mut output = OutputAdmission::new(OutputAdmissionLimits {
        projected_nodes: 1_000_000,
    });

    for (mutated, requested, run) in [
        (
            format!("{transcript}unexpected trailing data"),
            limits,
            limits,
        ),
        (
            transcript.clone(),
            WitnessDecodeLimits {
                bytes: transcript.len() - 1,
                values: 16,
            },
            limits,
        ),
    ] {
        let result = replay_falsified_function_e9(
            &filament_contract_codegen::KaniRunOutcome::Falsified {
                counterexample: std::mem::take(&mut mutated),
            },
            &harness.rust.path,
            &harness,
            &package,
            requested,
            run,
            &mut output,
        );
        assert!(matches!(
            result,
            Err(FunctionReplayIntakeError::Playback(_))
        ));
    }
}
