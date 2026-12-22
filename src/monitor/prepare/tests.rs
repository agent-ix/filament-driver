// SPDX-License-Identifier: AGPL-3.0-or-later
//! Complete preparation keeps the request's native storage leases alive with
//! the executable program and its runtime monitor wrapper.

use std::rc::Rc;

use filament_contract_model::CheckedPackageReadLimits;
use filament_contract_runtime::monitor::StepBudget;
use filament_exact::{
    Bounds, Cancel, Integer, Rational, StorageBudget, StorageClass, ValueLimits,
};
use filament_observation::authority::{
    self, clock, progress, AuthoritySelection, Context, History, Limits, OpenClosed,
    SubjectSelection, TemporalBoundary,
};
use filament_observation::{
    admit, AdmissionOutcome, AdmissionRequest, AdmittedRecord, Anchor, ClockRange, Digest,
    Identity, Member, ObservationBinding, PackageSelection, ProducerConfiguration,
    QualifiedSubject, ResourceLimits, Revision, ScopeKind, ScopeSelection, StaticProducerBundle,
    SubjectIdentity, SubjectKind, ValueState, Visibility, NATIVE_LINKED_PACKAGE_FORMAT,
    PRODUCER_INTERFACE_VERSION,
};
use fsl_analyze::monitor_root::{
    emit_plan_root, PlanAuthoritySelection, PlanAuthorityValidationCaps, PlanRootRequest,
};
use fsl_foundation::SourceIdentity;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_engine::monitor_plan::{MonitorTarget, TimingObligationSettings};
use fsl_semantics_library::library::LibraryName;
use ix_trace_rs::trace;

#[path = "../../../tests/common/dependency_fixtures.rs"]
mod dependency_fixtures;

use super::*;

fn value_limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 1_000_000,
        decimal_digits: 1_000_000,
        scale_expansion: 1_000_000,
        text_input_bytes: 1_000_000,
        text_scalars: 1_000_000,
        normalized_scalars: 1_000_000,
        unit_edges: 1_000_000,
        value_occurrences: 1_000_000,
    }
}

fn rational_integer(value: Integer) -> Rational {
    let cancel = Cancel::new();
    let bounds = Bounds::new(value_limits(), cancel);
    let storage = StorageBudget::new(StorageClass::Workspace, 1024);
    Rational::from_parts(&value, &Integer::one(), &bounds, &storage)
        .expect("small fixture rational is admitted")
}

fn id(value: &str) -> Identity {
    Identity::new(value)
}

fn observation_clock() -> clock::Selection {
    clock::Selection::new(id("clock:monitor-events"), id("1"))
}

fn observation_source() -> Identity {
    id("source:monitor-events")
}

fn observation_owner(rows: Vec<progress::AssociationRow>) -> (progress::View, SubjectSelection) {
    let limits = Limits::owner_max();
    let mut candidate = StaticProducerBundle {
        bundle_identity: Some("bundle:monitor-observations".to_owned()),
        bundle_revision: Some(Revision::producer("1")),
        interface_version: Some(PRODUCER_INTERFACE_VERSION.to_owned()),
        configuration: Some(ProducerConfiguration {
            configuration_identity: "configuration:monitor-observations".to_owned(),
            digest: StaticProducerBundle::default()
                .canonical_digest_selection()
                .unwrap(),
        }),
        ..StaticProducerBundle::default()
    };
    candidate.digest = Some(candidate.canonical_digest_selection().unwrap());
    let producer = candidate.admit().expect("real static producer admission");
    let subject = QualifiedSubject::new(
        &producer,
        SubjectKind::new(b"type:monitor".to_vec()).unwrap(),
        SubjectIdentity::new(b"object:monitor".to_vec()).unwrap(),
    );
    let mut request = AdmissionRequest {
        package: PackageSelection {
            format: NATIVE_LINKED_PACKAGE_FORMAT.to_owned(),
            identity: id("package:monitor-observations"),
            revision: id("1"),
            digest: Digest::new([1; 32]),
        },
        producer,
        binding: ObservationBinding {
            identity: id("binding:monitor"),
            source_identity: observation_source(),
            schema_identity: id("schema:monitor"),
            signal_identity: id("signal:monitor"),
            trigger_identity: id("trigger:monitor"),
            unit: id("unit:reading"),
            subject_kind: subject.kind().clone(),
            required: true,
        },
        expected_subject: subject.clone(),
        relationships: Vec::new(),
        relationship_extents: Vec::new(),
        required_relationships: Vec::new(),
        scope: ScopeSelection {
            population_identity: id("unassigned"),
            membership_rule_identity: id("unassigned"),
            membership_digest: Digest::new([0; 32]),
            membership_document: Vec::new(),
            required_member_identities: vec![id("member:monitor")],
            observation_sources: vec![observation_source()],
            completeness_dependencies: vec![id("completeness:monitor")],
            progress_dependencies: vec![id("progress:monitor")],
            clock_identity: id("clock:monitor-events"),
            clock_revision: id("1"),
            membership_complete: true,
            closure_identity: Some(id("closure:monitor")),
            closure_digest: Some(Digest::new([2; 32])),
            kind: ScopeKind::Window {
                window_identity: id("window:monitor"),
            },
            range: ClockRange::Timestamp {
                start_nanos: 0,
                end_nanos: 30,
            },
            members: vec![Member {
                object_identity: id("member:monitor"),
                record_identity: id("unassigned"),
                anchor: Anchor::TimestampNanos(10),
            }],
        },
        records: vec![AdmittedRecord {
            identity: id("unassigned"),
            binding_identity: id("binding:monitor"),
            source_identity: observation_source(),
            schema_identity: id("schema:monitor"),
            subject,
            signal_identity: id("signal:monitor"),
            trigger_identity: id("trigger:monitor"),
            unit: id("unit:reading"),
            value: ValueState::Present {
                value_type: id("type:reading"),
                canonical_value: "1".to_owned(),
            },
            visibility: Visibility::External,
            anchor: Anchor::TimestampNanos(10),
            event_time_nanos: 10,
            ingestion_time_nanos: Some(11),
            causal_relationship_identity: None,
            clock_identity: id("clock:monitor-events"),
            clock_revision: id("1"),
            clock_uncertainty_nanos: 0,
        }],
        limits: ResourceLimits {
            max_records: 1,
            max_members: 1,
            max_relationships: 0,
            max_required_relationships: 0,
        },
    };
    let record = authority::observation::record_identity(&request.records[0], limits).unwrap();
    request.records[0].identity = record.clone();
    request.scope.members[0].record_identity = record;
    authority::population::assign_request_identities(&mut request, limits).unwrap();
    let qualified = match admit(request) {
        AdmissionOutcome::Available { observation } => observation,
        other => panic!("observation owner refused fixture: {other:?}"),
    };
    let subject = SubjectSelection {
        scope_identity: id("window:monitor"),
        population_identity: qualified.scope().population_identity.clone(),
    };
    let owner = AuthoritySelection {
        definition_identity: id("definition:monitor-progress"),
        definition_revision: id("1"),
        definition_digest: Digest::new([3; 32]),
    };
    let context = Context::new(History::batch(&qualified), &owner, &subject, 1, None);
    let selection = progress::Selection::new(
        observation_clock(),
        vec![observation_source()],
        TemporalBoundary::TimestampedEvent {
            lower_nanos: 0,
            upper_inclusive_nanos: 29,
            carrier_end_exclusive_nanos: 30,
            watermark_nanos: 30,
        },
        OpenClosed::Closed,
        id("trigger:monitor"),
        authority::observation::CutoffSelection::new(
            id("clock:monitor-events"),
            id("1"),
            40,
            authority::observation::CutoffRule::IngestionTimeAtOrBefore,
            id("1"),
        ),
        id("restoration:monitor"),
    )
    .with_association(rows);
    let document = progress::derive(context, &selection, limits).unwrap();
    let context = Context::new(History::batch(&qualified), &owner, &subject, 1, None);
    let view = progress::read(document.bytes(), context, &selection, limits).unwrap();
    (view, subject)
}

fn real_plan_root() -> fsl_analyze::monitor_root::PlanRoot {
    let domain = std::fs::read(dependency_fixtures::fsl_example(
        "config-version/model.semantic-ir.json",
    ))
    .expect("fixture domain model");
    let parsed: serde_json::Value = serde_json::from_slice(&domain).unwrap();
    let identity = parsed["package"]["identity"].as_str().unwrap();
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
function recordParameter using v(t: Point): Boolean pure {{ true }}
temporal SelectedMonitor using timed over (candidate: Selected::ConfigVersion) clock "model-time" on origin {{
    eventually[0 ms, 4 ms] holds(candidate.versionNumber >= 0)
}}
"#
    );
    let cancel = Cancel::new();
    let bounds = Bounds::new(value_limits(), cancel.clone());
    let storage = StorageBudget::new(StorageClass::Workspace, 64 * 1024 * 1024);
    let packages = fsl_model_intake::package_input([domain.as_slice()], &bounds, &storage).unwrap();
    let target = MonitorTarget {
        counter: "counter".to_owned(),
        unit: "ms".to_owned(),
        width_bits: 16,
        uncertainty: rational_integer(Integer::zero()),
        max_event_rate: Some(rational_integer(Integer::from(2_u64))),
        max_reading_gap: 100,
        max_activations: 8,
    };
    emit_plan_root(
        &PlanRootRequest {
            source: &SourceIdentity::new("agent-ix", "monitor-preparation-lifetime"),
            path: "monitor-preparation-lifetime.native",
            bytes: source.as_bytes(),
            packages: &packages,
            package_name: &LibraryName::new("agent-ix/monitor-preparation-lifetime").unwrap(),
            limits: SpineLimits::default(),
            clause: "SelectedMonitor",
            target: &target,
            settings: &TimingObligationSettings::default(),
            bounds: &bounds,
            storage: &storage,
        },
        &cancel,
    )
    .expect("genuine public final PlanRoot producer")
}

fn progress_row(
    root: &fsl_analyze::monitor_root::PlanRoot,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> progress::AssociationRow {
    use filament_checked::model::temporal::TimeSourceKind;

    let source = &root
        .checked_unit()
        .package()
        .checker_record()
        .time_sources()[0];
    let claim = root.plan().subject();
    let node = |key| {
        progress::NodeIdentity::from_key(key, Limits::owner_max())
            .expect("authentic checked node identity")
    };
    progress::AssociationRow {
        model: source.model.clone(),
        model_node: node(source.model_node.clone()),
        claim: progress::ClaimOccurrence::new(
            node(claim.clause_node().clone()),
            claim.occurrence().origin(),
        ),
        source: match &source.source {
            TimeSourceKind::Dense => progress::TimeSource::Dense,
            TimeSourceKind::Tick { operation, period } => progress::TimeSource::Tick {
                operation: operation.clone(),
                operation_node: node(source.tick_operation_anchor.as_ref().unwrap().clone()),
                period_numerator: period
                    .numerator()
                    .to_decimal_text(bounds, storage)
                    .unwrap()
                    .as_str()
                    .to_owned(),
                period_denominator: period
                    .denominator()
                    .to_decimal_text(bounds, storage)
                    .unwrap()
                    .as_str()
                    .to_owned(),
            },
        },
        unit: source.unit.clone(),
        unit_node: node(source.unit_node.clone()),
        time_dimension: node(source.time_dimension.clone()),
        observation_source: observation_source().as_str().to_owned(),
        observation_clock: "clock:monitor-events".to_owned(),
        observation_revision: "1".to_owned(),
    }
}

fn prepare_real_monitor(
    storage_limit: u64,
    observer: &mut dyn FnMut(&'static str, &[u64], u64),
) -> Result<PreparedMonitorProgram, Error> {
    let root = real_plan_root();
    let test_cancel = Cancel::new();
    let test_bounds = Bounds::new(value_limits(), test_cancel);
    let test_storage = StorageBudget::new(StorageClass::Workspace, 1 << 20);
    let (progress, observation_subject) =
        observation_owner(vec![progress_row(&root, &test_bounds, &test_storage)]);
    let source = root.checked_unit().source().identity().clone();
    let claim = root.plan().subject().clone();
    let clock = observation_clock();
    let observation_source = observation_source();
    let selection = PlanAuthoritySelection {
        source: &source,
        claim: &claim,
        observation_subject: &observation_subject,
        observation_clock: &clock,
        observation_source: &observation_source,
    };
    let expected_time_dimension_key = root
        .checked_unit()
        .package()
        .checker_record()
        .time_sources()[0]
        .time_dimension
        .clone();
    let expected_time_dimension = serde_json::from_value(
        fsl_foundation::node_wire::node_key_to_json(
            &expected_time_dimension_key,
            &test_bounds,
            &test_storage,
        )
        .expect("the expected Time dimension key encodes"),
    )
    .expect("the expected Time dimension is a checked node ID");
    let cancel = Cancel::new();
    prepare_monitor_with_phase_observer(
        root,
        selection,
        Some(progress),
        PlanAuthorityValidationCaps {
            read: CheckedPackageReadLimits {
                bytes: 1 << 26,
                nodes: 1_000_000,
                edges: 10_000_000,
                occurrences: 10_000_000,
                diagnostics: 10_000,
            },
            order: filament_canonical::Limits::new(1 << 20),
        },
        &expected_time_dimension,
        MonitorPreparationLimits {
            value_occurrences: 1_000_000,
            storage: storage_limit,
        },
        &cancel,
        observer,
    )
}

#[trace("FR-019-AC-1", "FR-019-AC-2", "FR-019-AC-7")]
#[test]
fn complete_preparation_uses_one_cumulative_storage_cap_and_retains_leases_until_drop() {
    let mut phases = Vec::new();
    let prepared = prepare_real_monitor(64 * 1024 * 1024, &mut |phase, leases, live| {
        phases.push((phase, leases.to_vec(), live));
    })
    .expect("complete bounded monitor preparation");
    assert_eq!(
        phases
            .iter()
            .map(|(phase, _, _)| *phase)
            .collect::<Vec<_>>(),
        ["closure", "types", "lowering", "layout"]
    );
    for pair in phases.windows(2) {
        let (_, previous, previous_live) = &pair[0];
        let (_, current, current_live) = &pair[1];
        assert!(
            current.starts_with(previous),
            "each later phase retains the earlier lease prefix"
        );
        let new_bytes = current[previous.len()..].iter().sum::<u64>();
        assert!(new_bytes > 0, "each real phase retains new storage");
        assert!(
            *current_live >= previous_live.saturating_add(new_bytes),
            "the shared storage owner accounts for each retained phase"
        );
    }

    let owner = Rc::downgrade(&prepared._leases);
    assert!(
        !prepared._leases.borrow().is_empty(),
        "the prepared program retains charged leases"
    );
    assert!(owner.upgrade().is_some(), "the program owns its leases");

    let cancel = Cancel::new();
    let monitor = prepared
        .build(
            StepBudget {
                work: u64::MAX,
                scalar: value_limits(),
                stack_frames: 1_024,
                scratch_elements: 100_000,
                scratch_bytes: 64 * 1024 * 1024,
                retained_bytes: 64 * 1024 * 1024,
            },
            &cancel,
        )
        .expect("runtime monitor build retains prepared storage owner");
    assert!(
        owner.upgrade().is_some(),
        "the built monitor retains its leases"
    );
    drop(monitor);
    assert!(
        owner.upgrade().is_none(),
        "dropping the monitor releases its leases"
    );
}
