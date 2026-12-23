// SPDX-License-Identifier: AGPL-3.0-or-later
//! Authentic ordinary-source record admission, independently of monitor closure.

use filament_contract_model::{
    CheckedNodeId, CheckedPackageReadLimits, ExactTypeProjectionBoundedError,
    ExactTypeProjectionErrorCode, SelectedExactIdentities,
};
use filament_driver::monitor::source_record::{
    admit_source_records as admit_source_records_bounded, AdmittedSourceRecords,
    SourceRecordAdmissionError, SourceRecordAdmissionErrorCode,
};
use filament_driver::monitor::MonitorPreparationLimits;
use filament_exact::{
    Bounds, Cancel, CancelCause, PhysicalStop, Presence, Stop, StorageBudget, StorageClass,
    ValueType,
};
use fsl_foundation::{node_wire::node_key_to_json, SourceIdentity};
use fsl_model_intake::package_input;
use fsl_package_base::Emission;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_spine::spine::{check, parse, select, DependencyInput, ParseRequest};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use ix_trace_rs::trace;

#[path = "common/dependency_fixtures.rs"]
mod dependency_fixtures;

const JOIN_LIMITS: MonitorPreparationLimits = MonitorPreparationLimits {
    value_occurrences: 100_000,
    storage: 1_000_000,
};

// PlanRoot production, strict reading and joining hold several MiB of live workspace.
const PLAN_ROOT_LIMITS: MonitorPreparationLimits = MonitorPreparationLimits {
    value_occurrences: 100_000,
    storage: 64 << 20,
};

#[path = "common/units.rs"]
mod units;

fn owners(limits: MonitorPreparationLimits) -> units::RequestOwner {
    let mut value_limits = fsl_foundation::setting::default_value_limits();
    value_limits.value_occurrences = limits.value_occurrences;
    units::RequestOwner::new(value_limits, StorageClass::Workspace, limits.storage)
}

fn admit_source_records(
    emission: &Emission,
    evidence: &filament_contract_model::CheckedPackageEvidence,
    read_limits: CheckedPackageReadLimits,
    limits: MonitorPreparationLimits,
) -> Result<AdmittedSourceRecords, SourceRecordAdmissionError> {
    let owner = owners(limits);
    admit_source_records_bounded(
        emission,
        evidence,
        read_limits,
        &owner.bounds,
        &owner.storage,
    )
}

fn produce(identity: &str) -> (std::sync::Arc<Emission>, CheckedNodeId, CheckedNodeId) {
    let source = r#"language "ix:native" edition "1-draft";
profile v = "filament.value.complete/v1";
record Point { x: Integer; y: Integer; }
record Tagged { p: Point; note: Boolean?; maybe: Option<Integer>; }
record Tree { weight: Integer; kids: Sequence<Tree>[0, 3]; rest: Option<Tree>; }
function tagged using v(t: Tagged): Boolean pure { true }
function tree using v(t: Tree): Boolean pure { true }
"#;
    let limits = SpineLimits::default();
    let owner = units::RequestOwner::generous();
    let parsed = parse(
        &ParseRequest {
            source: &SourceIdentity::new("agent-ix", identity),
            path: "records.native",
            bytes: source.as_bytes(),
        },
        limits.source,
        &owner.cancel,
    )
    .unwrap()
    .into_value();
    let packages =
        package_input(std::iter::empty::<&[u8]>(), &owner.bounds, &owner.storage).unwrap();
    let selected = select(
        &parsed,
        &packages,
        limits.model,
        &owner.bounds,
        &owner.storage,
    )
    .unwrap()
    .into_value();
    let checked = check::<fsl_package_write::UseEmissionBudget>(
        &parsed,
        fsl_replay_spine::spine::UnitCheckOptions::new(
            format!("agent-ix/{identity}"),
            &selected,
            &DependencyInput::default(),
            limits,
            &owner.bounds,
            &owner.storage,
        ),
    )
    .unwrap()
    .into_value();
    let id = |name| {
        let original = checked
            .package()
            .checker_record()
            .function_identity(name)
            .unwrap();
        serde_json::from_value(node_key_to_json(&original, &owner.bounds, &owner.storage).unwrap())
            .unwrap()
    };
    let tagged = id("tagged");
    let tree = id("tree");
    (
        fsl_replay_engine::spine::package(&checked, limits.package, &owner.cancel)
            .unwrap()
            .into_value()
            .shared_emission()
            .clone(),
        tagged,
        tree,
    )
}

fn assert_complete_producer_rows(admitted: &AdmittedSourceRecords, emission: &Emission) {
    let originals = emission.selected_source_record_rows();
    assert!(
        !originals.is_empty(),
        "authentic producer supplies source records"
    );
    assert_eq!(admitted.rows().count(), originals.len());
    for original in emission.selected_source_record_rows() {
        let row = admitted
            .rows()
            .find(|r| r.structural_node == original.structural_node)
            .unwrap();
        assert_eq!(row.structural_node, original.structural_node);
        assert_eq!(row.source_authority, original.source_authority);
        assert_eq!(row.source_identity, original.source_identity);
        assert_eq!(row.qualified_declaration, original.qualified_declaration);
        assert_eq!(row.record_key, original.record_key);
        assert_eq!(row.members.len(), original.members.len());
        for (actual, original) in row.members.iter().zip(&original.members) {
            assert_eq!(
                actual.original_member_identity,
                original.original_member_identity
            );
            assert_eq!(actual.admitted_name, original.admitted_name);
            assert_eq!(actual.presence, original.presence);
            assert_eq!(actual.type_node.as_ref(), original.type_node.as_ref());
            assert_eq!(actual.value_type.as_ref(), original.value_type.as_ref());
            assert_eq!(actual.member_type, original.member_type);
            assert_eq!(actual.collections, original.collections);
        }
    }
}

#[trace("FR-018-AC-1", "FR-018-AC-3", "FR-018-AC-4")]
#[test]
fn authentic_complete_rows_and_parameter_projections_preserve_opaque_types() {
    let (emission, tagged, tree) = produce("record-positive");
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    assert_eq!(admitted.rows().count(), 3);
    assert_complete_producer_rows(&admitted, &emission);
    let row = admitted
        .rows()
        .find(|r| r.qualified_declaration == [Box::from("Tagged")])
        .unwrap();
    assert_eq!(row.members[1].presence, Presence::Optional);
    assert_eq!(
        row.members[1].value_type.as_deref(),
        Some(&ValueType::Boolean)
    );
    assert_eq!(row.members[2].presence, Presence::Required);
    assert!(matches!(
        row.members[2].value_type.as_deref(),
        Some(ValueType::Option(_))
    ));
    for (function, name) in [(tagged, "Tagged"), (tree, "Tree")] {
        let owner = owners(JOIN_LIMITS);
        let header = admitted
            .package()
            .source_callable_bounded(&function, &owner.bounds, &owner.storage)
            .unwrap();
        let parameter = &header.callable().unwrap().parameters[0];
        let owner = owners(JOIN_LIMITS);
        let projected = admitted
            .project(parameter, &owner.bounds, &owner.storage)
            .unwrap();
        let row = admitted
            .rows()
            .find(|r| r.qualified_declaration == [Box::from(name)])
            .unwrap();
        assert_eq!(
            projected.value_type(),
            &ValueType::Composite(row.record_key.clone())
        );
        assert_eq!(projected.source_record_view(), Some(row));
        let owner = owners(MonitorPreparationLimits {
            value_occurrences: 100_000,
            storage: u64::MAX,
        });
        let expected = admitted
            .package()
            .project_exact_type_bounded(
                parameter,
                &SelectedExactIdentities::empty(),
                &owner.bounds,
                &owner.storage,
            )
            .unwrap_err();
        assert!(
            matches!(expected, ExactTypeProjectionBoundedError::Refused(error)
            if error.code == ExactTypeProjectionErrorCode::UnavailableIdentityWitness)
        );
        let short_owner = owners(MonitorPreparationLimits {
            storage: 0,
            ..JOIN_LIMITS
        });
        let expected = admitted
            .project(parameter, &short_owner.bounds, &short_owner.storage)
            .unwrap_err();
        assert!(matches!(
            expected,
            ExactTypeProjectionBoundedError::Stopped(Stop::Physical(
                PhysicalStop::WorkspaceLimit {
                    class: StorageClass::Workspace,
                    bound: 0,
                    ..
                }
            ))
        ));
    }
    drop(emission);
    assert_eq!(
        admitted.rows().count(),
        3,
        "owned native rows outlive producer setup"
    );
}

#[trace("FR-018-AC-2")]
#[test]
fn join_exhaustion_preserves_the_exact_native_failure() {
    let (emission, _, _) = produce("record-budget");
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    let owner = owners(MonitorPreparationLimits {
        storage: 0,
        ..JOIN_LIMITS
    });
    let stopped = SelectedExactIdentities::empty()
        .with_source_record_rows_bounded(
            admitted.package(),
            admitted.rows().cloned(),
            &owner.bounds,
            &owner.storage,
        )
        .unwrap_err();
    assert!(matches!(
        stopped,
        ExactTypeProjectionBoundedError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Workspace,
            bound: 0,
            ..
        }))
    ));
}

#[trace("FR-018-AC-5")]
#[test]
fn authentic_join_preserves_bounded_stop_and_structural_refusal() {
    let (emission, _, _) = produce("record-native-budget");
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    let join = |owner: &units::RequestOwner| {
        SelectedExactIdentities::empty().with_source_record_rows_bounded(
            admitted.package(),
            admitted.rows().cloned(),
            &owner.bounds,
            &owner.storage,
        )
    };
    let with_storage = |storage| {
        owners(MonitorPreparationLimits {
            storage,
            ..JOIN_LIMITS
        })
    };
    // Smallest storage bound at which the join of these rows completes.
    let (mut refused, mut enough) = (0_u64, JOIN_LIMITS.storage);
    assert!(join(&with_storage(refused)).is_err());
    assert!(join(&with_storage(enough)).is_ok());
    while enough - refused > 1 {
        let middle = refused + (enough - refused) / 2;
        if join(&with_storage(middle)).is_ok() {
            enough = middle;
        } else {
            refused = middle;
        }
    }
    assert!(join(&with_storage(enough)).is_ok());
    let stopped = join(&with_storage(enough - 1)).unwrap_err();
    assert!(matches!(
        stopped,
        ExactTypeProjectionBoundedError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Workspace,
            bound,
            ..
        })) if bound == enough - 1
    ));

    let cancelled = owners(JOIN_LIMITS);
    cancelled.cancel.cancel(CancelCause::Requested);
    assert!(matches!(
        join(&cancelled).unwrap_err(),
        ExactTypeProjectionBoundedError::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    ));

    let owner = owners(JOIN_LIMITS);
    let missing = admitted
        .package()
        .project_exact_type_bounded(
            &admitted.rows().next().unwrap().structural_node,
            &SelectedExactIdentities::empty(),
            &owner.bounds,
            &owner.storage,
        )
        .unwrap_err();
    assert!(
        matches!(missing, ExactTypeProjectionBoundedError::Refused(error)
        if error.code == ExactTypeProjectionErrorCode::UnavailableIdentityWitness)
    );
}

/// These are counterfactual native-row structural controls, never authentic
/// producer inputs to the public driver API.
#[trace("FR-018-AC-2")]
#[test]
fn native_structural_controls_reject_corrupt_claims_without_granting_authority() {
    let (emission, _, _) = produce("record-controls");
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    let original = admitted.rows().find(|r| r.members.len() == 3).unwrap();
    let mut controls = Vec::new();
    let mut row = original.clone();
    row.source_identity = "foreign".into();
    controls.push(row);
    let mut row = original.clone();
    row.qualified_declaration = vec!["foreign".into()];
    controls.push(row);
    let mut row = original.clone();
    row.members.pop();
    controls.push(row);
    let mut row = original.clone();
    row.members.swap(0, 1);
    controls.push(row);
    let mut row = original.clone();
    row.members[0].presence = Presence::Optional;
    controls.push(row);
    let mut row = original.clone();
    row.members[0].type_node = Some(original.structural_node.clone());
    controls.push(row);
    let mut row = original.clone();
    row.members[0].original_member_identity = "".into();
    controls.push(row);
    let mut row = original.clone();
    row.members[0].admitted_name = "foreign".into();
    controls.push(row);
    for row in controls {
        let owner = owners(JOIN_LIMITS);
        let error = SelectedExactIdentities::empty()
            .with_source_record_rows_bounded(
                admitted.package(),
                [row],
                &owner.bounds,
                &owner.storage,
            )
            .unwrap_err();
        let ExactTypeProjectionBoundedError::Refused(error) = error else {
            panic!("corrupt identity witness must be refused")
        };
        assert_eq!(
            error.code,
            ExactTypeProjectionErrorCode::MismatchedIdentityWitness
        );
    }
    let owner = owners(JOIN_LIMITS);
    let duplicate = SelectedExactIdentities::empty()
        .with_source_record_rows_bounded(
            admitted.package(),
            [original.clone(), original.clone()],
            &owner.bounds,
            &owner.storage,
        )
        .unwrap_err();
    let ExactTypeProjectionBoundedError::Refused(duplicate) = duplicate else {
        panic!("duplicate identity witness must be refused")
    };
    assert_eq!(
        duplicate.code,
        ExactTypeProjectionErrorCode::ConflictingIdentityWitness
    );
    let (foreign_emission, _, _) = produce("record-foreign");
    let foreign = admit_source_records(
        &foreign_emission,
        foreign_emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    let owner = owners(JOIN_LIMITS);
    assert!(SelectedExactIdentities::empty()
        .with_source_record_rows_bounded(
            admitted.package(),
            foreign.rows().cloned(),
            &owner.bounds,
            &owner.storage,
        )
        .is_err());
}

#[trace("FR-018-AC-3")]
#[test]
fn reader_incompleteness_retains_its_original_native_payload() {
    let (emission, _, _) = produce("record-read-limit");
    let limits = CheckedPackageReadLimits {
        bytes: 0,
        ..CheckedPackageReadLimits::bounded()
    };
    let native = filament_contract_model::read_checked_package(
        emission.package().bytes(),
        limits,
        emission.evidence(),
    );
    let filament_contract_model::CheckedPackageDispatchResult::Incomplete(expected) = native else {
        panic!("zero bytes must stop native reading")
    };
    let actual = admit_source_records(&emission, emission.evidence(), limits, JOIN_LIMITS)
        .err()
        .unwrap();
    assert_eq!(
        actual.code(),
        SourceRecordAdmissionErrorCode::ReadIncomplete
    );
    let SourceRecordAdmissionError::ReadIncomplete(actual) = actual else {
        panic!("reader incompleteness remains distinct")
    };
    assert_eq!(actual, expected);
}

/// IR cannot authenticate producer-owned opaque values. Only the immutable
/// Emission, rather than acceptance of a caller-created row, supplies authority.
#[trace("FR-018-AC-3")]
#[test]
fn native_opaque_claim_acceptance_does_not_replace_emission_authority() {
    let (emission, _, _) = produce("record-opaque-control");
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    let original = admitted
        .rows()
        .find(|r| r.qualified_declaration == [Box::from("Tagged")])
        .unwrap();
    let point = admitted
        .rows()
        .find(|r| r.qualified_declaration == [Box::from("Point")])
        .unwrap();
    let mut counterfactual = original.clone();
    counterfactual.record_key = point.record_key.clone();
    counterfactual.members[0].value_type = Some(std::sync::Arc::new(ValueType::Boolean));
    counterfactual.members[0].original_member_identity = "producer-owned-original-name".into();
    let owner = owners(JOIN_LIMITS);
    let structural_only = SelectedExactIdentities::empty()
        .with_source_record_rows_bounded(
            admitted.package(),
            [counterfactual.clone()],
            &owner.bounds,
            &owner.storage,
        )
        .unwrap();
    assert_eq!(
        structural_only.source_record_rows().next(),
        Some(&counterfactual)
    );
    assert_ne!(counterfactual.record_key, original.record_key);
    assert_ne!(
        counterfactual.members[0].value_type,
        original.members[0].value_type
    );
    let authentic = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    assert_eq!(
        authentic
            .rows()
            .find(|r| r.structural_node == original.structural_node),
        Some(original)
    );
}

#[trace("FR-018-AC-1", "FR-018-AC-3")]
#[test]
fn final_real_plan_root_emission_retains_its_source_record_rows() {
    use filament_exact::{Integer, Rational};
    use fsl_analyze::monitor_root::{emit_plan_root, PlanRootRequest};
    use fsl_replay_engine::monitor_plan::{MonitorTarget, TimingObligationSettings};
    use fsl_semantics_library::library::LibraryName;

    let document = std::fs::read(dependency_fixtures::fsl_example(
        "config-version/model.semantic-ir.json",
    ))
    .expect("the owner model document");
    let parsed_document: serde_json::Value = serde_json::from_slice(&document).unwrap();
    let identity = parsed_document["package"]["identity"].as_str().unwrap();
    let owner = owners(PLAN_ROOT_LIMITS);
    let packages = package_input([document.as_slice()], &owner.bounds, &owner.storage).unwrap();
    let source = format!(
        r#"language "ix:native" edition "1-draft";
profile v = "filament.value.complete/v1";
profile timed = "filament.temporal.timed/v1";
profile complete = "filament.temporal.complete/v1";
model Selected = "{identity}";
dimension Time;
unit second : Time = rational(1, 1);
unit ms : Time = rational(1, 1000) * second;
time Selected dense unit ms;
record Point {{ x: Integer; y: Integer; }}
record Tagged {{ p: Point; note: Boolean?; maybe: Option<Integer>; }}
function recordParameter using v(t: Tagged): Boolean pure {{ true }}
temporal SelectedMonitor using timed over (candidate: Selected::ConfigVersion) clock "model-time" on origin {{
    eventually[0 ms, 4 ms] holds(candidate.versionNumber >= 0)
}}
"#
    );
    let target = MonitorTarget {
        counter: "counter".to_owned(),
        unit: "ms".to_owned(),
        width_bits: 16,
        uncertainty: Rational::from_parts(
            &Integer::zero(),
            &Integer::one(),
            &owner.bounds,
            &owner.storage,
        )
        .unwrap(),
        max_event_rate: Some(
            Rational::from_parts(
                &Integer::from(2_u64),
                &Integer::one(),
                &owner.bounds,
                &owner.storage,
            )
            .unwrap(),
        ),
        max_reading_gap: 100,
        max_activations: 8,
    };
    let root = emit_plan_root(
        &PlanRootRequest {
            source: &SourceIdentity::new("agent-ix", "record-plan-root"),
            path: "record-plan-root.native",
            bytes: source.as_bytes(),
            packages: &packages,
            package_name: &LibraryName::new("agent-ix/record-plan-root").unwrap(),
            limits: SpineLimits::default(),
            clause: "SelectedMonitor",
            target: &target,
            settings: &TimingObligationSettings::default(),
            bounds: &owner.bounds,
            storage: &owner.storage,
        },
        &owner.cancel,
    )
    .expect("genuine public final PlanRoot producer");
    let read_limits = CheckedPackageReadLimits {
        bytes: 8 * 1024 * 1024,
        nodes: 100_000,
        edges: 1_000_000,
        occurrences: 1_000_000,
        diagnostics: 1_000,
    };
    // The current producer retains complete admission evidence. Deliberately
    // omit it only for this negative reader control.
    let missing_evidence = filament_contract_model::CheckedPackageEvidence::new();
    let native = filament_contract_model::read_checked_package(
        root.emission().package().bytes(),
        read_limits,
        &missing_evidence,
    );
    let filament_contract_model::CheckedPackageDispatchResult::Refused(expected) = native else {
        panic!("original model documents are required by the strict owner reader")
    };
    let error = admit_source_records(
        root.emission(),
        &missing_evidence,
        read_limits,
        PLAN_ROOT_LIMITS,
    )
    .err()
    .unwrap();
    assert_eq!(error.code(), SourceRecordAdmissionErrorCode::ReadRefused);
    let SourceRecordAdmissionError::ReadRefused(actual) = error else {
        panic!("native reader refusal remains distinct")
    };
    assert_eq!(*actual, expected);
    let evidence = root.emission().evidence().clone();
    let admitted = admit_source_records(
        root.emission(),
        &evidence,
        CheckedPackageReadLimits {
            bytes: 8 * 1024 * 1024,
            nodes: 100_000,
            edges: 1_000_000,
            occurrences: 1_000_000,
            diagnostics: 1_000,
        },
        PLAN_ROOT_LIMITS,
    )
    .unwrap_or_else(|error| {
        let filament_contract_model::CheckedPackageDispatchResult::AdmittedV2(package) =
            filament_contract_model::read_checked_package(
                root.emission().package().bytes(),
                read_limits,
                &evidence,
            )
        else {
            panic!("the original final emission must first strictly admit")
        };
        let SourceRecordAdmissionError::Join(_native) = &error else {
            panic!("authentic final record admission failed: {error:?}")
        };
        let _ = package;
        panic!("authentic final record join failed: {error:?}");
    });
    assert_eq!(admitted.package().monitor_plans().count(), 1);
    assert_complete_producer_rows(&admitted, root.emission());
    for row in admitted.rows() {
        assert!(admitted.package().node_kind(&row.structural_node).is_some());
        for member in &row.members {
            assert!(admitted
                .package()
                .node_kind(member.type_node.as_ref().unwrap())
                .is_some());
        }
    }
    for (original_name, admitted_name) in [("origin_tick", "origin"), ("amount", "value")] {
        let (producer, index) = root
            .emission()
            .selected_source_record_rows()
            .iter()
            .find_map(|row| {
                row.members
                    .iter()
                    .position(|member| {
                        member.original_member_identity.as_ref() == original_name
                            && member.admitted_name.as_ref() == admitted_name
                    })
                    .map(|index| (row, index))
            })
            .expect("genuine generated row retains its original identity and final binding rename");
        let row = admitted
            .rows()
            .find(|row| row.structural_node == producer.structural_node)
            .unwrap();
        assert_eq!(
            row.members[index].original_member_identity.as_ref(),
            original_name
        );
        assert_eq!(row.members[index].admitted_name.as_ref(), admitted_name);
        assert_eq!(
            row.members[index].type_node.as_ref(),
            producer.members[index].type_node.as_ref()
        );
        assert_eq!(
            row.members[index].value_type.as_ref(),
            producer.members[index].value_type.as_ref()
        );
    }
}

#[trace("FR-018-AC-3")]
#[test]
fn source_record_error_catalog_has_exact_distinct_round_trip_spellings() {
    use SourceRecordAdmissionErrorCode::{
        CatalogUnavailable, Join, ReadIncomplete, ReadRefused, Stopped,
    };

    let expected = [
        (ReadRefused, "read_refused"),
        (ReadIncomplete, "read_incomplete"),
        (CatalogUnavailable, "catalog_unavailable"),
        (Join, "join"),
        (Stopped, "stopped"),
    ];
    assert_eq!(
        SourceRecordAdmissionErrorCode::all(),
        &[
            ReadRefused,
            ReadIncomplete,
            CatalogUnavailable,
            Join,
            Stopped
        ]
    );
    let mut spellings = std::collections::BTreeSet::new();
    for (code, spelling) in expected {
        assert_eq!(code.as_str(), spelling);
        assert_eq!(
            SourceRecordAdmissionErrorCode::from_code(spelling),
            Some(code)
        );
        assert!(
            spellings.insert(code.as_str()),
            "distinct catalog spellings"
        );
        assert_eq!(
            SourceRecordAdmissionErrorCode::from_code(&spelling.to_uppercase()),
            None
        );
    }
    for invalid in [
        "",
        "unknown",
        "ReadRefused",
        "read-refused",
        " join",
        "join ",
        "read_incomplete\n",
    ] {
        assert_eq!(SourceRecordAdmissionErrorCode::from_code(invalid), None);
    }
}

/// A clock-entry member keeps its FSpec type rendering and collection layers
/// through admission: the driver passes the producer row through unchanged.
#[trace("FR-018-AC-1")]
#[test]
fn clock_entry_member_type_and_collections_pass_through_admission() {
    let source = "language \"ix:native\" edition \"1-draft\";\n        profile v = \"filament.value.complete/v1\";\n        profile P = \"filament.temporal.complete/v1\";\n        dimension Time; unit ms : Time = rational(1, 1); time Order dense unit ms;\n        record W { c: Clock; n: Integer; }\n        object Order { w: W; }\n        function f using v(t: W): Boolean pure { true }\n";
    let limits = SpineLimits::default();
    let owner = units::RequestOwner::generous();
    let parsed = parse(
        &ParseRequest {
            source: &SourceIdentity::new("agent-ix", "clock-entry"),
            path: "clock.native",
            bytes: source.as_bytes(),
        },
        limits.source,
        &owner.cancel,
    )
    .unwrap()
    .into_value();
    let packages =
        package_input(std::iter::empty::<&[u8]>(), &owner.bounds, &owner.storage).unwrap();
    let selected = select(
        &parsed,
        &packages,
        limits.model,
        &owner.bounds,
        &owner.storage,
    )
    .unwrap()
    .into_value();
    let checked = check::<fsl_package_write::UseEmissionBudget>(
        &parsed,
        fsl_replay_spine::spine::UnitCheckOptions::new(
            "agent-ix/clock-entry".to_owned(),
            &selected,
            &DependencyInput::default(),
            limits,
            &owner.bounds,
            &owner.storage,
        ),
    )
    .unwrap()
    .into_value();
    let packaged = fsl_replay_engine::spine::package(&checked, limits.package, &owner.cancel)
        .unwrap()
        .into_value();
    let emission = packaged.emission();
    let originals: Vec<_> = emission
        .selected_source_record_rows()
        .iter()
        .flat_map(|row| row.members.iter())
        .collect();
    assert!(
        originals.iter().any(|member| member.member_type.is_some()),
        "the producer emits a clock entry with a member type"
    );
    let admitted = admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        JOIN_LIMITS,
    )
    .unwrap();
    assert_complete_producer_rows(&admitted, &emission);
}

/// A bounded stop is classified by the phase that raised it: during the strict read it
/// is `stopped` and carries the native `Stop`; during the join it is `join` and carries
/// the native `ExactTypeProjectionBoundedError::Stopped`. No owner is returned.
#[trace("FR-018-AC-6")]
#[test]
fn a_read_stop_has_code_stopped_and_a_join_stop_has_code_join() {
    let (emission, _, _) = produce("record-stop-codes");
    let admit_with = |owner: &units::RequestOwner| {
        admit_source_records_bounded(
            &emission,
            emission.evidence(),
            CheckedPackageReadLimits::bounded(),
            &owner.bounds,
            &owner.storage,
        )
    };
    let with_storage = |storage| {
        owners(MonitorPreparationLimits {
            storage,
            ..JOIN_LIMITS
        })
    };

    let cancelled = owners(JOIN_LIMITS);
    cancelled.cancel.cancel(CancelCause::Requested);
    let error = admit_with(&cancelled)
        .err()
        .expect("a cancelled read stops");
    assert_eq!(error.code(), SourceRecordAdmissionErrorCode::Stopped);
    assert!(matches!(
        error,
        SourceRecordAdmissionError::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    ));

    let error = admit_with(&with_storage(0))
        .err()
        .expect("no storage stops the read");
    assert_eq!(error.code(), SourceRecordAdmissionErrorCode::Stopped);
    assert!(matches!(
        error,
        SourceRecordAdmissionError::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));

    // Cancel on the n-th cancellation poll. Early polls belong to the strict read; the
    // first poll count past it lands in the join, which must say `join`.
    let at_poll = |poll: usize| {
        let seen = Arc::new(AtomicUsize::new(0));
        let holder = Arc::new(OnceLock::<Cancel>::new());
        let (observer_seen, observer_holder) = (Arc::clone(&seen), Arc::downgrade(&holder));
        let cancel = Cancel::observing(move || {
            if observer_seen.fetch_add(1, Ordering::SeqCst) + 1 == poll {
                if let Some(cancel) = observer_holder.upgrade().and_then(|h| h.get().cloned()) {
                    cancel.cancel(CancelCause::Requested);
                }
            }
        });
        holder.set(cancel.clone()).expect("the holder is set once");
        let owner = units::RequestOwner {
            bounds: Bounds::new(
                fsl_foundation::setting::default_value_limits(),
                cancel.clone(),
            ),
            storage: StorageBudget::new(StorageClass::Workspace, JOIN_LIMITS.storage),
            cancel,
        };
        admit_with(&owner).err().map(|error| error.code())
    };
    let past_the_read = |poll| at_poll(poll) != Some(SourceRecordAdmissionErrorCode::Stopped);
    let (mut inside_read, mut past) = (0_usize, 1_000_000_usize);
    assert!(past_the_read(past));
    while past - inside_read > 1 {
        let middle = inside_read + (past - inside_read) / 2;
        if past_the_read(middle) {
            past = middle;
        } else {
            inside_read = middle;
        }
    }
    assert_eq!(
        at_poll(past),
        Some(SourceRecordAdmissionErrorCode::Join),
        "the first cancellation after the strict read stops the join"
    );
}
