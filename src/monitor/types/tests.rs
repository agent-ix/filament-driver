// SPDX-License-Identifier: AGPL-3.0-or-later
//! Defensive clock-row rejection over an original admitted source identity.

use super::*;
use filament_contract_model::CheckedPackageReadLimits;
use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
use filament_semantic_value::checking::{CheckMode, CheckingLimits};
use fsl_foundation::SourceIdentity;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_spine::spine::{parse, select, ParseRequest};
use ix_trace_rs::trace;

/// Unsupported-refusal component: a clock-shaped member refuses as Unsupported with
/// its original node and path before a runtime field is constructed. This is
/// a defensive input control, with no clock witness admission or full failure
/// classification claim.
#[trace("FR-017-AC-4")]
#[test]
fn clock_record_member_refuses_without_a_substitute_runtime_type() {
    let source = SourceIdentity::new("agent-ix", "clock-row-refusal");
    let text = "language \"ix:native\" edition \"1-draft\";\n\
        profile v = \"filament.value.complete/v1\";\n\
        record Reading { amount: Integer; }\n\
        function read using v(r: Reading): Integer pure { r.amount }\n";
    let limits = SpineLimits::default();
    let cancel = Cancel::new();
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        cancel.clone(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 1_000_000);
    let packages = fsl_model_intake::ModelPackageInput::new();
    let parsed = parse(
        &ParseRequest {
            source: &source,
            path: "clock-row.native",
            bytes: text.as_bytes(),
        },
        limits.source,
        &cancel,
    )
    .unwrap()
    .into_value();
    let models = select(&parsed, &packages, limits.model, &bounds, &storage)
        .unwrap()
        .into_value();
    let declarations = fsl_semantics_check::check::PackageDeclarations::assemble(
        parsed.source().reference().clone(),
        "clock-row-refusal".to_owned(),
        parsed.unit().clone(),
        models.selected_models().clone(),
        Vec::new(),
        &bounds,
        &storage,
    )
    .unwrap();
    let mut source_use = fsl_package_write::UseEmissionBudget::new(limits.package.emit(), &cancel);
    let graph = source_use
        .check_source(
            declarations,
            CheckMode::Linked,
            CheckingLimits::default(),
            &fsl_semantics_check::check::test_support::ZeroRewardEvaluator,
            false,
        )
        .unwrap();
    let prepared = fsl_package_write::link_prepared(graph, source_use).unwrap();
    let emission = fsl_package_write::original_source_operation(&prepared)
        .unwrap()
        .emit(&fsl_package_write::EmitRequest::new(limits.package.emit()))
        .unwrap();
    let admitted = crate::monitor::source_record::admit_source_records(
        &emission,
        emission.evidence(),
        CheckedPackageReadLimits::bounded(),
        &bounds,
        &storage,
    )
    .unwrap();
    let row = admitted
        .rows()
        .find(|row| row.qualified_declaration == [Box::<str>::from("Reading")])
        .unwrap();
    assert_eq!(row.source_authority.as_ref(), "agent-ix");
    assert_eq!(row.source_identity.as_ref(), "clock-row-refusal");
    let mut budget = super::super::budget::Budget::with_owners(
        MonitorPreparationLimits {
            value_occurrences: 100_000,
            storage: 1_000_000,
        },
        &cancel,
        bounds,
        storage,
    );
    let fields = source_record_fields(admitted.package(), row, &mut budget).unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].value_type(), &ValueType::Integer);
    let original = row.structural_node.clone();
    let mut clock_row = row.clone();
    clock_row.members[0].type_node = None;
    clock_row.members[0].value_type = None;
    clock_row.members[0].member_type = Some("ix://filament/native/Clock".into());
    let error = match source_record_fields(admitted.package(), &clock_row, &mut budget) {
        Ok(_) => panic!("a clock entry has no runtime value representation"),
        Err(error) => error,
    };
    let Error::Unsupported(refusal) = error else {
        panic!("clock entries require the typed unsupported payload");
    };
    assert_eq!(refusal.locus.node, original);
    assert_eq!(
        &refusal.locus.structural_key,
        admitted.package().structural_key(&original).unwrap()
    );
    assert!(refusal.locus.body_path.is_empty());
    assert!(clock_row.members[0].value_type.is_none());
    assert_eq!(
        clock_row.members[0].member_type.as_deref(),
        Some("ix://filament/native/Clock")
    );
}
