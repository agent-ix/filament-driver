// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned invariant E-9 dispatch control over an admitted FSL package.

use std::collections::BTreeMap;

use filament_contract_codegen as cg;
use filament_contract_codegen::replay::state_clause::{
    DocumentLabel, StateClauseReplay, StateObjectAddress,
};
use filament_contract_model::CheckedNodePathSegment;
use filament_driver::{
    build_registry, drive, replay_invariant_e9, CompileInput, FslCg, GenerationInput,
    ReplayE9Result,
};
use filament_exact::CancelCause;
use fsl_foundation::exec::{Exec, StorageOwner};
use fsl_foundation::SourceIdentity;
use fsl_replay_base::bounds::ReplayLimits;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_spine::spine::call_site::{CallSiteContext, CallSiteUnit};
use fsl_replay_spine::spine::DependencyInput;
use fsl_semantics_model::model::observation::{AnchorKind, SelectedAnchor};
use ix_trace_rs::trace;
use serde_json::json;

#[path = "common/units.rs"]
mod units;

fn invariant_fixture() -> (
    cg::replay::e9::StateClauseReplayRequest,
    units::RequestOwner,
) {
    let source = b"language \"ix:native\" edition \"1-draft\";\nprofile v = \"filament.value.complete/v1\";\nmodel M = \"driver/model\";\ninvariant Positive using v on M::Base at current { self.balance >= 1 }\n";
    let domain = json!({
        "contractVersion": "2.0.0",
        "canonicalization": {"algorithm": "rfc8785-v1"},
        "source": {"identity": "ix://driver/model", "version": "1.0.0", "dialect": "spec-bundle"},
        "package": {"identity": "driver/model", "version": "1.0.0", "mappingVersions": [], "profileVersions": []},
        "occurrences": [], "extensions": [],
        "constructs": [
            {"kind": {"module": "driver/model", "name": "entity"}, "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.object-type/v1"}},
            {"kind": {"module": "driver/model", "name": "value_type"}, "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.value-type/v1"}},
            {"kind": {"module": "driver/model", "name": "population"}, "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.population/v1"}}
        ],
        "types": [
            {"identity": "ix://driver/model/Amount", "displayName": "Amount", "kind": {"module": "driver/model", "name": "value_type"}, "roles": [], "origin": {"generated": {"generatorIdentity": "ix://driver/model/Amount", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/Amount"]}}, "extensions": [], "unknownPolicy": "reject", "scalar": "integer", "constraints": [
                {"identity": "ix://driver/model/Amount/min", "keyword": "min", "operands": {"value": "0"}, "appliesTo": "ix://filament/native/Integer", "diagnosticCode": "bound.min", "origin": {"generated": {"generatorIdentity": "ix://driver/model/Amount", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/Amount"]}}},
                {"identity": "ix://driver/model/Amount/max", "keyword": "max", "operands": {"value": "10"}, "appliesTo": "ix://filament/native/Integer", "diagnosticCode": "bound.max", "origin": {"generated": {"generatorIdentity": "ix://driver/model/Amount", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/Amount"]}}}
            ]},
            {"identity": "ix://driver/model/Base", "displayName": "Base", "kind": {"module": "driver/model", "name": "entity"}, "roles": [], "origin": {"generated": {"generatorIdentity": "ix://driver/model/Base", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/Base"]}}, "constraints": [], "extensions": [], "unknownPolicy": "reject", "supertypes": [], "fields": [{"identity": "ix://driver/model/Base/balance", "name": "balance", "typeRef": "ix://driver/model/Amount", "presence": "required", "nullable": false, "defaultKind": "none", "multiplicity": {"lower": 1, "upper": 1, "ordered": false, "unique": true}, "origin": {"generated": {"generatorIdentity": "ix://driver/model/Base/balance", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/Base/balance"]}}}], "operations": [{"identity": "ix://driver/model/Base/touch", "name": "touch", "params": [], "pre": [], "post": [], "origin": {"source": {"sourceIdentity": "ix://driver/model", "path": "model", "startLine": 1, "startColumn": 1}}, "frame": {"modifies": [], "creates": [], "deletes": []}}]}
        ],
        "populations": [{"identity": "ix://driver/model/accounts", "displayName": "Accounts", "kind": {"module": "driver/model", "name": "population"}, "members": ["ix://driver/model/Base"], "extent": "closed", "origin": {"generated": {"generatorIdentity": "ix://driver/model/accounts", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/model/accounts"]}}}]
    })
    .to_string()
    .into_bytes();
    let owner = units::RequestOwner::generous();
    let bounds = std::sync::Arc::new(owner.bounds.clone());
    let storage = std::sync::Arc::new(owner.storage.clone());
    let packages = fsl_model_intake::package_input([domain.as_slice()], &bounds, &storage).unwrap();
    let driven = drive(
        &FslCg,
        CompileInput {
            source: SourceIdentity::new("driver", "invariant"),
            path: "invariant",
            bytes: source,
            package_name: "invariant",
            packages: &packages,
            limits: SpineLimits::default(),
            cancel: owner.cancel.clone(),
        },
        &build_registry(&[]).unwrap(),
        None,
        GenerationInput::default(),
    )
    .unwrap();
    let clause_name = fsl_replay_base::outcome::call_site_refusal::ClauseName(
        filament_exact::Identifier::construct("Positive".to_owned(), &bounds, &storage).unwrap(),
    );
    let exec = Exec::route_root(
        &bounds,
        StorageOwner::new((*storage).clone(), "storage.work"),
    );
    let clocks = fsl_replay_spine::spine::RequestClocks::default();
    let located = CallSiteContext::new()
        .call_site::<fsl_package_write::UseEmissionBudget, _>(
            SourceIdentity::new("driver", "invariant"),
            CallSiteUnit::new("invariant", "invariant", source),
            fsl_replay_spine::spine::call_site::CallSiteInputs {
                packages: &packages,
                dependencies: &DependencyInput::default(),
                clocks: &clocks,
            },
            &clause_name,
            &exec,
        )
        .unwrap();
    {
        let fsl = driven
            .package()
            .package()
            .state_clause("Positive")
            .expect("clause");
        eprintln!(
            "SITE {}",
            located.site.node.to_debug_text(&bounds, &storage).unwrap().as_str()
        );
        eprintln!(
            "IDENT {}",
            fsl.identity().to_debug_text(&bounds, &storage).unwrap().as_str()
        );
    }
    let checked = driven.checked();
    let mut keys = fsl_package_base::wire_id::StructuralKeys::default();
    let clause_node = checked
        .resolved_graph()
        .nodes
        .iter()
        .enumerate()
        .find(|(index, _)| {
            let id = checked.structural_key_at(*index).unwrap();
            keys.key(id, &bounds, &storage).unwrap() == located.site.node
        })
        .map(|(_, node)| node.node_id.clone())
        .unwrap();
    let object_node = checked
        .resolved_graph()
        .nodes
        .iter()
        .map(|node| &node.node_id)
        .find(|node| {
            node.path.iter().any(|segment| {
                matches!(segment, CheckedNodePathSegment::Name(name) if name.as_ref() == "ix://driver/model/Base")
            }) && checked.model_object_fields(node).is_ok()
        })
        .unwrap()
        .clone();
    let obligation_identity = fsl_package_base::obligation_identity::ObligationIdentity::new(
        located.site.node,
        None,
        u32::try_from(located.site.occurrence.origin().ordinal()).unwrap(),
    );
    let replay = StateClauseReplay::new_invariant(cg::InvariantReplayInputs {
        bounds: &bounds,
        storage: &storage,
        run: cg::ReplayInputs {
            decode_limits: cg::WitnessDecodeLimits {
                bytes: 100_000,
                values: 100,
            },
            package_name: "invariant".into(),
            source: cg::LockedSource {
                authority: "driver".into(),
                identity: "invariant".into(),
                bytes: source.to_vec(),
            },
            invocation: filament_semantic_value::value_path::InvocationDocumentRef {
                authority: "driver".into(),
                identity: "invocation".into(),
                revision_namespace: "fixture".into(),
                revision: "invariant-1".into(),
            },
            function_observation: None,
            dependencies: Vec::new(),
            bounds: bounds.clone(),
            storage: storage.clone(),
            stage_limits: BTreeMap::new(),
            supplied_limits: None,
            declared_domains: Vec::new(),
            replay_limits: ReplayLimits::default(),
            clocks: Default::default(),
        },
        packages: vec![cg::ProvidedDocument { bytes: domain }],
        package: checked,
        clause_node: &clause_node,
        object_node: &object_node,
        state_fields: vec!["balance".into()],
        clause: clause_name,
        object: StateObjectAddress {
            population: "ix://driver/model/accounts".into(),
            key: "one".into(),
            object_type: "ix://driver/model/Base".into(),
        },
        anchor: SelectedAnchor {
            kind: AnchorKind::Handler,
            name: "touch".into(),
        },
        snapshot_label: DocumentLabel {
            authority: "driver".into(),
            identity: "current".into(),
        },
        playback: vec![("balance".into(), 0)],
        unread_values: Vec::new(),
        obligation_identity,
    })
    .unwrap();
    let request = replay
        .prepare_e9()
        .unwrap()
        .with_derived_witness(Ok(None))
        .unwrap();
    (request, owner)
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn driver_invariant_dispatch_calls_fsl_and_returns_the_clause_result_family() {
    let (request, owner) = invariant_fixture();
    let result =
        replay_invariant_e9(request, &owner.cancel).expect("FSL receives the invariant request");
    assert!(matches!(result, ReplayE9Result::StateClause(_)));
}

#[trace("FR-009-AC-31", "TC-016")]
#[test]
fn driver_invariant_dispatch_stops_on_the_callers_cancel_owner() {
    let (request, owner) = invariant_fixture();
    owner.cancel.cancel(CancelCause::Requested);
    assert!(matches!(
        replay_invariant_e9(request, &owner.cancel),
        Err(fsl_replay::ReplayRefusal::Stopped(record))
            if record.cause == fsl_foundation::stop_record::StopCause::Cancelled
    ));
}
