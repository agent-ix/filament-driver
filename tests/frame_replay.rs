// SPDX-License-Identifier: AGPL-3.0-or-later
//! Production frame preparation with real FSL selection and public CG construction.

use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use filament_contract_codegen::{
    self as cg, FrameReplayInputs, LockedSource, ProvidedDocument, ReplayInputs, SelectedFrameItem,
    WitnessDecodeLimits,
};
use filament_driver::{
    build_registry, drive, replay_frame_e9, CompileInput, Driven, FrameReplayFailure, FslCg,
    GenerationInput, KaniInput, ProviderManifest,
};
use filament_exact::{Bounds, Cancel, CancelCause, Identifier, StorageBudget, StorageClass};
use fsl_foundation::SourceIdentity;
use fsl_replay_base::bounds::ReplayLimits;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_base::outcome::call_site_refusal::ClauseName;
use fsl_replay_base::shared_wire::request_clocks::RequestClocks;
use fsl_replay_base::witness::ClaimedChange;
use fsl_replay_spine::spine::DependencyInput;
use fsl_replay_spine::spine::{call_site::CallSiteContext, OperationName};
use fsl_semantics_model::model::observation::{DocumentRef, SelectedObject};
use ix_trace_rs::trace;
use serde_json::json;

#[path = "common/units.rs"]
mod units;

fn source() -> SourceIdentity {
    SourceIdentity::new("driver", "frame")
}

fn operation(name: &str) -> OperationName {
    let owner = units::RequestOwner::generous();
    OperationName {
        model: Identifier::construct("M".to_owned(), &owner.bounds, &owner.storage)
            .expect("model identifier fits the test owner"),
        object: Identifier::construct("Child".to_owned(), &owner.bounds, &owner.storage)
            .expect("object identifier fits the test owner"),
        operation: Identifier::construct(name.to_owned(), &owner.bounds, &owner.storage)
            .expect("operation identifier fits the test owner"),
    }
}

struct Fixture {
    unit: String,
    domain: Vec<u8>,
    driven: Driven<'static>,
    harness: cg::StateFrameIdentity,
    site: fsl_replay_spine::spine::call_site::OperationSite,
    clause_node: filament_contract_model::CheckedNodeId,
    clause_identity: fsl_package_base::obligation_identity::ObligationIdentity,
    index: usize,
    transcript: String,
}

impl Fixture {
    fn new(redefined: bool) -> Self {
        let owner = units::RequestOwner::generous();
        let origin = |identity: &str| {
            json!({"generated": {"generatorIdentity": "ix://driver/model",
            "generatorVersion": "1.0.0", "inputIdentities": [identity]}})
        };
        let op = |owner: &str| {
            json!({"identity": format!("ix://driver/model/{owner}/touch"),
            "name": "touch", "params": [], "pre": [], "post": [],
            "origin": {"source": {"sourceIdentity": "ix://driver/model", "path": "model",
                "startLine": 1, "startColumn": 1}},
            "frame": {"modifies": [], "creates": [], "deletes": []}})
        };
        let ty = |name: &str, parents, operations| {
            json!({"identity": format!("ix://driver/model/{name}"),
            "displayName": name, "kind": {"module": "driver/model", "name": "entity"},
            "roles": [], "origin": origin(&format!("ix://driver/model/{name}")), "constraints": [], "extensions": [],
            "unknownPolicy": "reject", "supertypes": parents, "fields": if name == "Base" {json!([{
                "identity": "ix://driver/model/Base/balance", "name": "balance",
                "typeRef": "ix://driver/model/Amount", "presence": "required", "nullable": false, "defaultKind": "none", "multiplicity": {"lower": 1, "upper": 1, "ordered": false, "unique": true},
                "origin": origin("ix://driver/model/Base/balance")}])} else {json!([])}, "operations": operations})
        };
        let mut child_op = op("Child");
        child_op["redefines"] = json!("ix://driver/model/Base/touch");
        let domain = json!({"contractVersion": "2.0.0", "canonicalization": {"algorithm": "rfc8785-v1"},
            "source": {"identity": "ix://driver/model", "version": "1.0.0", "dialect": "spec-bundle"},
            "package": {"identity": "driver/model", "version": "1.0.0", "mappingVersions": [], "profileVersions": []},
            "occurrences": [], "extensions": [], "constructs": [{"kind": {"module": "driver/model", "name": "entity"},
                "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {},
                    "meaning": "filament.meaning.model.object-type/v1"}},
                {"kind": {"module": "driver/model", "name": "value_type"}, "moduleVersion": "1.0.0",
                    "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.value-type/v1"}}],
            "types": [{"identity": "ix://driver/model/Amount", "displayName": "Amount", "kind": {"module": "driver/model", "name": "value_type"},
                "roles": [], "origin": origin("ix://driver/model/Amount"), "extensions": [], "unknownPolicy": "reject", "scalar": "integer",
                "constraints": [
                    {"identity": "ix://driver/model/Amount/min", "keyword": "min", "operands": {"value": "0"}, "appliesTo": "ix://filament/native/Integer", "diagnosticCode": "bound.min", "origin": origin("ix://driver/model/Amount")},
                    {"identity": "ix://driver/model/Amount/max", "keyword": "max", "operands": {"value": "10"}, "appliesTo": "ix://filament/native/Integer", "diagnosticCode": "bound.max", "origin": origin("ix://driver/model/Amount")} ]}, ty("Base", json!([]), json!([op("Base")])),
                ty("Child", json!(["ix://driver/model/Base"]), if redefined {json!([child_op])} else {json!([])})]})
            .to_string().into_bytes();
        let child_binding = if redefined {
            "    operation M::Child::touch to \"Child::touch\" receiver \"self\" ();\n"
        } else {
            ""
        };
        let unit = format!(
            "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"filament.value.complete/v1\";\n\
             profile link = \"filament.model.complete/v1\";\n\
             model M = \"driver/model\";\n\
             post Holds using v on M::Child::touch {{ self.balance >= pre(self.balance) }}\n\
             abstraction Bindings using link {{\n\
                 type M::Base to \"Base\" {{ balance to \"balance\" means Int[0, 10]; }};\n\
                 type M::Child to \"Child\" {{ balance to \"balance\" means Int[0, 10]; }};\n\
                 operation M::Base::touch to \"Base::touch\" receiver \"self\" ();\n\
             {child_binding}}}\n"
        );
        let unit = if redefined {
            unit
        } else {
            unit.replace("on M::Child::touch", "on M::Base::touch")
        };
        let packages =
            fsl_model_intake::package_input([domain.as_slice()], &owner.bounds, &owner.storage)
                .unwrap();
        let driven = drive(
            &FslCg,
            CompileInput {
                source: source(),
                path: "frame",
                bytes: unit.as_bytes(),
                package_name: "frame",
                packages: &packages,
                limits: SpineLimits::default(),
                cancel: owner.cancel.clone(),
            },
            &build_registry(&[ProviderManifest {
                identity: "kani".to_owned(),
                advertises: vec![(
                    Some("operation-contract".to_owned()),
                    Some("bounded".to_owned()),
                )],
                domains: Some(vec!["integer".to_owned()]),
                bounds: None,
                fairness_kinds: None,
                wire: None,
            }])
            .unwrap(),
            None,
            GenerationInput {
                kani: Some(KaniInput {
                    ceilings: cg::ProofCeilings {
                        memory_bytes: NonZeroU64::new(1_048_576).unwrap(),
                        wall_clock: Duration::from_secs(1),
                    },
                    subject_path: "crate::subject",
                    unwind: 1,
                }),
                scalar_execution: None,
            },
        )
        .unwrap();
        let user_crate = tempfile::tempdir().expect("temporary Rust crate");
        std::fs::create_dir(user_crate.path().join("src")).expect("crate source directory");
        std::fs::write(
            user_crate.path().join("Cargo.toml"),
            "[package]\nname = \"driver-frame-fixture\"\nversion = \"0.1.0\"\n",
        )
        .expect("write the Rust crate manifest");
        std::fs::write(
            user_crate.path().join("src/lib.rs"),
            "pub struct Base { pub balance: i64 }\nimpl Base { pub fn touch(&mut self) {} }\npub struct Child { pub balance: i64 }\nimpl Child { pub fn touch(&mut self) {} }\n",
        )
        .expect("write the bound Rust operations");
        let dependencies = DependencyInput::default();
        let clocks = RequestClocks::default();
        let exec = fsl_foundation::exec::Exec::route_root(
            &owner.bounds,
            fsl_foundation::exec::StorageOwner::new(owner.storage.clone(), "storage.builder_bytes"),
        );
        let call_site_inputs = fsl_replay_spine::spine::call_site::CallSiteInputs {
            packages: &packages,
            dependencies: &dependencies,
            clocks: &clocks,
        };
        let located = CallSiteContext::new()
            .call_site::<fsl_package_write::UseEmissionBudget, _>(
                source(),
                fsl_replay_spine::spine::call_site::CallSiteUnit::new(
                    "frame",
                    "frame",
                    unit.as_bytes(),
                ),
                call_site_inputs,
                &operation("touch"),
                &exec,
            )
            .unwrap();
        let clause = CallSiteContext::new()
            .call_site::<fsl_package_write::UseEmissionBudget, _>(
                source(),
                fsl_replay_spine::spine::call_site::CallSiteUnit::new(
                    "frame",
                    "frame",
                    unit.as_bytes(),
                ),
                call_site_inputs,
                &ClauseName(
                    Identifier::construct("Holds".to_owned(), &owner.bounds, &owner.storage)
                        .expect("clause identifier fits the test owner"),
                ),
                &exec,
            )
            .unwrap();
        let package = driven.checked();
        let binding = fsl_package_read::export::export_bindings(
            driven.package().package(),
            std::slice::from_ref(&clause.site.occurrence),
            &owner.bounds,
            &owner.storage,
        )
        .expect("the selected source binding is admitted")
        .pop()
        .expect("the selected clause has an export row")
        .expect("the model operation is bound to Rust");
        let mut keys = fsl_package_base::wire_id::StructuralKeys::default();
        let clause_node = package
            .resolved_graph()
            .nodes
            .iter()
            .enumerate()
            .find(|(index, _)| {
                let original = package
                    .structural_key_at(*index)
                    .expect("each admitted row retains its structural key");
                keys.key(original, &owner.bounds, &owner.storage)
                    .expect("native structural key converts")
                    == clause.site.node
            })
            .map(|(_, node)| node.node_id.clone())
            .expect("the original FSL clause selects its admitted document-held node");
        let harness_clause_node = package
            .resolved_graph()
            .nodes
            .iter()
            .enumerate()
            .find(|(index, _)| {
                let original = package
                    .structural_key_at(*index)
                    .expect("each admitted row retains its structural key");
                keys.key(original, &owner.bounds, &owner.storage)
                    .expect("native structural key converts")
                    == clause.site.node
            })
            .map(|(_, node)| &node.node_id)
            .expect("the original FSL clause selects its admitted document-held node");
        let cancel = Cancel::new();
        let mut value_limits = fsl_foundation::setting::default_value_limits();
        value_limits.value_occurrences = 16_000_000;
        let mut generation = cg::GenerationContext::new(
            Bounds::new(value_limits, cancel.clone()),
            StorageBudget::new(StorageClass::Workspace, 1_000_000),
        );
        let harness = cg::generate_state_frame_obligations(
            &mut generation,
            &cg::StateFrameRequest {
                ceilings: cg::ProofCeilings {
                    memory_bytes: NonZeroU64::new(1024 * 1024).unwrap(),
                    wall_clock: Duration::from_secs(1),
                },
                package: driven.checked(),
                clause: harness_clause_node,
                link: cg::RuleFunctionLink {
                    bound: &binding,
                    user_crate: user_crate.path(),
                },
                unwind: filament_contract_codegen::kani::abi::KaniUnwind::Explicit(2),
            },
            cg::StateFrameRoleIdentities::new(
                fsl_package_base::obligation_identity::ObligationIdentity::new(
                    clause.site.node.clone(),
                    None,
                    u32::try_from(clause.site.occurrence.origin().ordinal()).unwrap(),
                ),
                located.site.obligation_identity().clone(),
            )
            .unwrap(),
        )
        .unwrap()
        .expect("state-frame obligations generate")
        .frame
        .identity;
        let index = driven
            .request_items
            .iter()
            .find(|item| item.occurrence() == &located.site.frame_occurrence)
            .unwrap()
            .index()
            .get();
        let transcript = format!(
            "/// Test generated for harness `{}`\n/// Check for `assertion`: \"frame\"\n#[test]\nfn kani_concrete_playback_check_1() {{\n    let concrete_vals: Vec<Vec<u8>> = vec![\n        // 0\n        vec![0, 0, 0, 0, 0, 0, 0, 0],\n    ];\n    kani::concrete_playback_run(concrete_vals, check);\n}}\n",
            harness.harness_path()
        );
        let clause_identity = located.site.obligation_identity().clone();
        Self {
            unit,
            domain,
            driven,
            harness,
            site: located.site,
            clause_node,
            clause_identity,
            index,
            transcript,
        }
    }

    fn inputs(&self) -> FrameReplayInputs<'_> {
        let owner = units::RequestOwner::generous();
        let limits = WitnessDecodeLimits {
            bytes: 100_000,
            values: 100,
        };
        let document = |value: serde_json::Value| ProvidedDocument {
            bytes: value.to_string().into_bytes(),
        };
        FrameReplayInputs {
            run: ReplayInputs {
                decode_limits: limits,
                package_name: "frame".into(),
                source: LockedSource {
                    authority: "driver".into(),
                    identity: "frame".into(),
                    bytes: self.unit.as_bytes().to_vec(),
                },
                invocation: filament_semantic_value::value_path::InvocationDocumentRef {
                    authority: "driver".into(),
                    identity: "frame-replay-run".into(),
                    revision_namespace: "fixture".into(),
                    revision: "frame-1".into(),
                },
                function_observation: None,
                dependencies: vec![],
                bounds: std::sync::Arc::new(owner.bounds),
                storage: std::sync::Arc::new(owner.storage),
                stage_limits: BTreeMap::new(),
                supplied_limits: None,
                declared_domains: vec![],
                replay_limits: ReplayLimits::default(),
                clocks: Default::default(),
            },
            packages: vec![ProvidedDocument {
                bytes: self.domain.clone(),
            }],
            state_documents: vec![
                document(
                    json!({"identity": {"authority": "driver", "identity": "invocation"},
                "self": {"population": "objects", "key": "one"}, "pre": {"identity": {"authority": "driver", "identity": "pre"}}}),
                ),
                document(
                    json!({"identity": {"authority": "driver", "identity": "pre"}, "populations": [{"population": "objects", "complete": true,
                    "objects": [{"key": "one", "type": "ix://driver/model/Child", "fields": {"balance": {"integer": "0"}}}]}]}),
                ),
            ],
            operation: operation("touch"),
            selected_item: SelectedFrameItem {
                package: self.driven.checked(),
                request_index: self.index,
                occurrence: &self.site.frame_occurrence,
            },
            selected_target: None,
            invocation: DocumentRef {
                authority: "driver".into(),
                identity: "invocation".into(),
            },
            change: ClaimedChange::FieldWrite {
                object: SelectedObject {
                    population: fsl_semantics_model::model::key::PopulationKey::decode(
                        "objects".to_owned(),
                    ),
                    key: "one".into(),
                },
                field: "other".into(),
            },
            harness: self.harness.clone(),
            playback: cg::parse_assertion_playback(
                &self.transcript,
                self.harness.harness_symbol.as_str(),
                self.harness.module_symbol.as_str(),
                limits.bytes,
                limits.values,
            )
            .unwrap(),
            requested_decode_limits: limits,
        }
    }

    fn state_clause_inputs(&self, owner: &units::RequestOwner) -> cg::StateClauseReplayInputs<'_> {
        cg::StateClauseReplayInputs {
            run: cg::ReplayInputs {
                decode_limits: cg::WitnessDecodeLimits {
                    bytes: 100_000,
                    values: 100,
                },
                package_name: "frame".into(),
                source: cg::LockedSource {
                    authority: "driver".into(),
                    identity: "frame".into(),
                    bytes: self.unit.as_bytes().to_vec(),
                },
                invocation: filament_semantic_value::value_path::InvocationDocumentRef {
                    authority: "driver".into(),
                    identity: "invocation".into(),
                    revision_namespace: "fixture".into(),
                    revision: "frame-1".into(),
                },
                function_observation: None,
                dependencies: Vec::new(),
                bounds: std::sync::Arc::new(filament_exact::Bounds::new(
                    owner.bounds.limits().clone(),
                    owner.cancel.clone(),
                )),
                storage: std::sync::Arc::new(owner.storage.clone()),
                stage_limits: BTreeMap::new(),
                supplied_limits: None,
                declared_domains: Vec::new(),
                replay_limits: ReplayLimits::default(),
                clocks: Default::default(),
            },
            packages: vec![ProvidedDocument {
                bytes: self.domain.clone(),
            }],
            package: self.driven.checked(),
            clause_node: &self.clause_node,
            state_fields: vec!["balance".into()],
            operation: operation("touch"),
            clause: ClauseName(
                Identifier::construct("Holds".to_owned(), &owner.bounds, &owner.storage)
                    .expect("clause identifier fits the request owner"),
            ),
            object: cg::replay::state_clause::StateObjectAddress {
                population: "objects".into(),
                key: "one".into(),
                object_type: "ix://driver/model/Base".into(),
            },
            invocation_label: cg::replay::state_clause::DocumentLabel {
                authority: "driver".into(),
                identity: "invocation".into(),
            },
            pre_label: cg::replay::state_clause::DocumentLabel {
                authority: "driver".into(),
                identity: "pre".into(),
            },
            post_label: cg::replay::state_clause::DocumentLabel {
                authority: "driver".into(),
                identity: "post".into(),
            },
            playback: vec![("balance".into(), 0)],
            post_state: vec![("balance".into(), 1)],
            obligation_identity: self.clause_identity.clone(),
        }
    }
}

#[trace("FR-009-AC-17", "TC-016")]
#[test]
fn frame_projection_preserves_inherited_and_redefined_declaring_owner() {
    for (redefined, owner) in [(false, "M.Base"), (true, "M.Child")] {
        let fixture = Fixture::new(redefined);
        let count = (
            fixture.driven.request_items.len(),
            fixture.driven.routed.len(),
        );
        let prepared = fixture
            .driven
            .prepare_frame_replay(fixture.inputs())
            .unwrap();
        let (wire, _, envelope, _, _, _, _) = prepared.into_parts();
        assert_eq!(fixture.site.frame_operation.object.render_dotted(), owner);
        assert!(matches!(
            envelope.replay_target(),
            fsl_replay::ReplayTarget::FrameOperation(operation)
                if operation == &fixture.site.frame_operation
        ));
        assert_eq!(
            wire.replay_target.members.frame_operation,
            Some(fixture.site.frame_operation.clone())
        );
        assert!(wire.replay_target.members.function.is_none());
        assert!(wire.replay_target.members.state_clause.is_none());
        assert!(!wire.replay_target.arguments);
        assert!(wire.replay_target.occurrence_key.is_none());
        assert_eq!(
            count,
            (
                fixture.driven.request_items.len(),
                fixture.driven.routed.len()
            )
        );
    }
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn driver_frame_dispatch_calls_fsl_and_returns_the_frame_result_family() {
    let fixture = Fixture::new(false);
    let prepared = fixture
        .driven
        .prepare_frame_replay(fixture.inputs())
        .unwrap();
    let result = replay_frame_e9(prepared, &Cancel::new());
    assert!(matches!(
        result,
        Err(fsl_replay::ReplayRefusal::Admission(_))
    ));
}

#[trace("FR-009-AC-31", "FR-009-AC-32", "TC-016")]
#[test]
fn frame_dispatch_forwards_the_callers_cancel_owner() {
    let fixture = Fixture::new(false);
    let frame = fixture
        .driven
        .prepare_frame_replay(fixture.inputs())
        .unwrap();
    // A handle of its own, so only the argument the driver forwards can stop FSL.
    let caller = Cancel::new();
    caller.cancel(CancelCause::Requested);
    assert!(matches!(
        replay_frame_e9(frame, &caller),
        Err(fsl_replay::ReplayRefusal::Request(
            fsl_replay::ReplayRequestRefusal::Stopped(filament_exact::Stop::Cancelled {
                cause: CancelCause::Requested
            })
        ))
    ));
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn state_clause_derivation_stops_on_the_callers_cancel_owner() {
    let fixture = Fixture::new(false);
    let owner = units::RequestOwner::generous();
    let preparation =
        cg::replay::state_clause::StateClauseReplay::new(fixture.state_clause_inputs(&owner))
            .expect("Codegen prepares the state-clause source context")
            .prepare_e9()
            .expect("Codegen validates the state-clause preparation");
    let caller = Cancel::new();
    caller.cancel(CancelCause::Requested);
    let derived = filament_driver::derive_state_clause_e9_request(preparation, &caller);
    if let Err(error) = &derived {
        eprintln!("GOT {error:?}");
    }
    assert!(matches!(
        derived,
        Err(cg::replay::state_clause::StateClauseReplayError::Refused(refusal))
            if matches!(
                refusal.as_ref(),
                fsl_replay::ReplayRefusal::Request(
                    fsl_replay::ReplayRequestRefusal::Stopped(filament_exact::Stop::Cancelled {
                        cause: CancelCause::Requested
                    })
                )
            )
    ));
}

#[trace("FR-009-AC-31", "FR-009-AC-32", "TC-016")]
#[test]
fn driver_state_clause_derivation_preserves_fsl_refusal() {
    let fixture = Fixture::new(false);
    let owner = units::RequestOwner::generous();
    let preparation =
        cg::replay::state_clause::StateClauseReplay::new(fixture.state_clause_inputs(&owner))
            .expect("Codegen prepares the state-clause source context")
            .prepare_e9()
            .expect("Codegen validates the state-clause preparation");
    let derived = filament_driver::derive_state_clause_e9_request(preparation, &owner.cancel);
    let Err(cg::replay::state_clause::StateClauseReplayError::Refused(refusal)) = derived else {
        panic!("FSL derivation refusal must remain typed through Driver");
    };
    assert!(format!("{refusal:?}").contains("wrong-role-mapping"));
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn driver_state_clause_dispatch_calls_fsl_and_preserves_typed_refusal() {
    let fixture = Fixture::new(false);
    let owner = units::RequestOwner::generous();
    let request =
        cg::replay::state_clause::StateClauseReplay::new(fixture.state_clause_inputs(&owner))
            .expect("Codegen prepares the selected state-clause request")
            .prepare_e9()
            .expect("Codegen validates the prepared state-clause request")
            .with_derived_witness(Ok(None))
            .expect("Codegen finalizes the request with no separating witness");

    let result = filament_driver::replay_state_clause_e9(request, &Cancel::new());
    assert!(matches!(
        result,
        Err(fsl_replay::ReplayRefusal::Admission(_))
    ));
}

fn assert_join_fault(result: Result<cg::replay::e9::FrameReplayRequest, FrameReplayFailure>) {
    let FrameReplayFailure::Driver(error) = result.err().expect("selection must fail closed")
    else {
        panic!("expected driver association fault");
    };
    assert_eq!(error.code(), "runtime_invariant");
    assert_eq!(error.stage(), filament_driver::DriverStage::Replay);
    assert!(matches!(
        *error,
        filament_driver::DriverRefusal::Fault(filament_driver::DriverFault::FrameReplayAssociation)
    ));
}

#[trace("FR-009-AC-19", "TC-016")]
#[test]
fn frame_projection_rejects_missing_changed_and_caller_populated_associations() {
    let fixture = Fixture::new(false);
    let other = Fixture::new(true);
    let mut inputs = fixture.inputs();
    inputs.selected_item.package = other.driven.checked();
    assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
    let mut inputs = fixture.inputs();
    inputs.selected_item.request_index = usize::MAX;
    assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
    let mut inputs = fixture.inputs();
    inputs.selected_target = Some(cg::SelectedFrameTarget {
        operation: fixture.site.frame_operation.clone(),
        package_id: fixture.harness.package.clone(),
        request_index: fixture.index,
        occurrence: fixture.site.frame_occurrence.clone(),
    });
    assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
    assert!(fixture
        .driven
        .request_items
        .iter()
        .any(|item| item.occurrence() != &fixture.site.frame_occurrence));
    for item in &fixture.driven.request_items {
        if item.occurrence() == &fixture.site.frame_occurrence {
            continue;
        }
        let mut inputs = fixture.inputs();
        inputs.selected_item.request_index = item.index().get();
        assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
        let mut inputs = fixture.inputs();
        inputs.selected_item.occurrence = item.occurrence();
        assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
    }
    for (role, ordinal) in [("claim", 0), ("generated", 1)] {
        let owner = units::RequestOwner::generous();
        let changed = filament_semantic_value::provenance::OccurrenceKey::new(
            fixture.site.frame_occurrence.node().clone(),
            filament_exact::Origin::construct(
                filament_exact::Role::construct(role.to_owned(), &owner.bounds, &owner.storage)
                    .expect("test occurrence role fits its owner"),
                ordinal,
                &owner.bounds,
                &owner.storage,
            )
            .expect("test occurrence fits its owner"),
        );
        let mut inputs = fixture.inputs();
        inputs.selected_item.occurrence = &changed;
        assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
    }
    let mut inputs = fixture.inputs();
    inputs.run.source.identity = "different".into();
    assert_join_fault(fixture.driven.prepare_frame_replay(inputs));
}

#[trace("FR-009-AC-18", "TC-016")]
#[test]
fn frame_projection_preserves_fsl_refusal_before_any_join_or_codegen_check() {
    let fixture = Fixture::new(false);
    let owner = units::RequestOwner::generous();
    let packages =
        fsl_model_intake::package_input([fixture.domain.as_slice()], &owner.bounds, &owner.storage)
            .unwrap();
    let dependencies = DependencyInput::default();
    let clocks = RequestClocks::default();
    let exec = fsl_foundation::exec::Exec::route_root(
        &owner.bounds,
        fsl_foundation::exec::StorageOwner::new(owner.storage.clone(), "storage.builder_bytes"),
    );
    let expected = CallSiteContext::new()
        .call_site::<fsl_package_write::UseEmissionBudget, _>(
            source(),
            fsl_replay_spine::spine::call_site::CallSiteUnit::new(
                "frame",
                "frame",
                fixture.unit.as_bytes(),
            ),
            fsl_replay_spine::spine::call_site::CallSiteInputs {
                packages: &packages,
                dependencies: &dependencies,
                clocks: &clocks,
            },
            &operation("missing"),
            &exec,
        )
        .unwrap_err();
    let mut inputs = fixture.inputs();
    inputs.operation = operation("missing");
    inputs.selected_item.request_index = usize::MAX;
    inputs.harness.state_fields.push("invalid-for-cg".into());
    let FrameReplayFailure::CallSite(actual) = fixture
        .driven
        .prepare_frame_replay(inputs)
        .err()
        .expect("FSL refusal")
    else {
        panic!("FSL refusal must precede driver and CG checks");
    };
    assert_eq!(actual.code(), expected.code());
    let (
        fsl_replay_base::outcome::call_site_refusal::CallSiteRefusal::UnknownOperation {
            selection: actual_selection,
            package: actual_package,
        },
        fsl_replay_base::outcome::call_site_refusal::CallSiteRefusal::UnknownOperation {
            selection: expected_selection,
            package: expected_package,
        },
    ) = (*actual, *expected)
    else {
        panic!("original FSL UnknownOperation payload must survive");
    };
    assert_eq!(actual_selection, expected_selection);
    assert_eq!(actual_package, expected_package);
}

#[trace("FR-009-AC-19", "TC-016")]
#[test]
fn public_reporting_inventory_cannot_rebind_retained_frame_request() {
    let mut fixture = Fixture::new(false);
    fixture.driven.request_items.reverse();
    fixture.driven.routed.clear();
    fixture.driven.settlements.clear();
    fixture
        .driven
        .prepare_frame_replay(fixture.inputs())
        .expect("authentic original selection survives reporting edits");
    fixture.driven.request_items.clear();
    fixture
        .driven
        .prepare_frame_replay(fixture.inputs())
        .expect("private request inventory remains authoritative");
}

#[trace("FR-009-AC-19", "TC-016")]
#[test]
fn frame_projection_preserves_native_codegen_failure_and_admitted_package_equality() {
    let fixture = Fixture::new(false);
    let admitted_copy = fixture.driven.checked().clone();
    let mut inputs = fixture.inputs();
    inputs.selected_item.package = &admitted_copy;
    fixture
        .driven
        .prepare_frame_replay(inputs)
        .expect("equal admitted package is the same selection");
    let mut inputs = fixture.inputs();
    inputs
        .harness
        .state_fields
        .push("not-granted-or-checked".into());
    let error = fixture
        .driven
        .prepare_frame_replay(inputs)
        .err()
        .expect("CG refusal");
    assert_eq!(
        error.code(),
        filament_driver::FrameReplayFailureCode::Codegen
    );
    let FrameReplayFailure::Codegen(cg::FrameReplayError::FieldSetMismatch {
        state_fields,
        granted,
        checked,
    }) = error
    else {
        panic!("native CG field-set refusal must survive unchanged");
    };
    assert_eq!(state_fields, ["balance", "not-granted-or-checked"]);
    assert!(granted.is_empty());
    assert_eq!(checked, ["balance"]);
    for code in filament_driver::FrameReplayFailureCode::all() {
        assert_eq!(
            filament_driver::FrameReplayFailureCode::from_code(code.as_str()),
            Some(*code)
        );
    }
    assert_eq!(
        filament_driver::FrameReplayFailureCode::from_code("unknown"),
        None
    );
}
