// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_contract_codegen::{CheckedFunctionErrorCode, KaniUnsupportedReason};
use filament_contract_codegen::{
    ContractNegotiationError, ContractPackageIncompleteProjection,
    ContractPackageRefusalProjection, ContractScalarError, EnvelopeRefusal, HarnessPath,
    HarnessSymbol, KaniObligationError, KaniScalarNativeError, KaniScalarNativeErrorClass,
    ModuleSymbol, OracleGenerationError, PackageRequestError, RoutedGenerationError,
    ScalarOracleStopKind,
};
use filament_contract_model::{
    CheckedNodeId, CheckedPackageIncomplete, CheckedPackageLimit, CheckedPackageRefusalCause,
    CheckedPackageRefusalCode, CheckedPackageRefusalLocation, JsonPointer,
};
use filament_exact::{
    Bounds, Cancel, CancelCause, Needed, NodeKey, Origin, PathSegment, PhysicalStop, Role, Stop,
    StorageBudget, StorageClass,
};
use filament_semantic_value::catalog::Category;
use fsl_foundation::EmptyBackendIdentity;
use ix_trace_rs::trace;

use super::{DriverFault, DriverRefusal, DriverStage, OutcomeKind};

fn test_owners() -> (Bounds, StorageBudget) {
    (
        Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        ),
        StorageBudget::new(StorageClass::Workspace, 4096),
    )
}

fn test_node(package: &str, name: &str) -> NodeKey {
    let (bounds, storage) = test_owners();
    NodeKey::construct(
        package.to_owned(),
        vec![PathSegment::Text(name.to_owned())],
        0,
        &bounds,
        &storage,
    )
    .expect("the bounded fixture node is admitted")
}

fn test_occurrence(
    name: &str,
    role_name: &str,
) -> filament_semantic_value::provenance::OccurrenceKey {
    let (bounds, storage) = test_owners();
    let role = Role::construct(role_name.to_owned(), &bounds, &storage)
        .expect("the bounded fixture role is admitted");
    filament_semantic_value::provenance::OccurrenceKey::new(
        NodeKey::construct(
            "pkg".to_owned(),
            vec![PathSegment::Text(name.to_owned())],
            0,
            &bounds,
            &storage,
        )
        .expect("the bounded fixture node is admitted"),
        Origin::construct(role, 0, &bounds, &storage)
            .expect("the bounded fixture origin is admitted"),
    )
}

#[trace("FR-001-AC-5", "FR-001-AC-22")]
#[test]
fn current_owner_boundary_catalog_failure_retains_operational_payload() {
    let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageCatalogUnavailable {
        path: "operations[3].constraints[1].kind".to_owned(),
        message: "unknown catalog member".to_owned(),
    });
    assert_eq!(refusal.code(), "runtime_invariant");
    assert_eq!(refusal.stage(), DriverStage::PackageRead);
    assert_eq!(refusal.kind(), OutcomeKind::Fault);
    assert!(refusal.package_read_diagnostic().is_none());
    assert!(
        matches!(refusal.envelope_refusal(), Some(EnvelopeRefusal::ContractPackageCatalogUnavailable { path, message })
            if path == "operations[3].constraints[1].kind" && message == "unknown catalog member")
    );
    assert!(refusal.to_string().contains("unknown catalog member"));
}

#[trace("TC-004", "FR-001-AC-22")]
#[test]
fn cg_reader_stop_retains_the_owner_stop_record() {
    let original = EnvelopeRefusal::ContractPackageReadStopped {
        stop: Stop::Cancelled {
            cause: CancelCause::Requested,
        },
    };
    let refusal = DriverRefusal::from(original.clone());
    assert_eq!(refusal.envelope_refusal(), Some(&original));
    let DriverRefusal::Envelope(retained) = &refusal else {
        panic!("the CG outcome must remain its original typed envelope");
    };
    assert_eq!(retained.as_ref(), &original);
    assert_eq!(refusal.code(), "cancelled");
    assert_eq!(refusal.stage(), DriverStage::PackageRead);
    assert_eq!(refusal.kind(), OutcomeKind::Cancelled);
    assert_eq!(refusal.fsl_category(), Some(Category::Incomplete));
    assert!(refusal.package_read_diagnostic().is_none());
    assert!(refusal.package_read_cause().is_none());
    assert!(refusal.package_read_refusal_projection().is_none());
    assert!(refusal.package_read_limit().is_none());
    assert!(refusal.to_string().contains("stopped"));
}

#[trace("FR-001-AC-22", "FR-009-AC-26")]
#[test]
fn codegen_graph_refusal_and_generation_stop_keep_explicit_boundary_mappings() {
    let graph = DriverRefusal::from(EnvelopeRefusal::ScalarGraphRefused);
    assert_eq!(graph.code(), "invalid_package");
    assert_eq!(graph.stage(), DriverStage::PackageRead);
    assert_eq!(graph.kind(), OutcomeKind::Refused);
    assert_eq!(graph.fsl_category(), Some(Category::Refusal));

    let stopped = DriverRefusal::Generation(RoutedGenerationError::Stopped(Stop::Cancelled {
        cause: CancelCause::Requested,
    }));
    assert_eq!(stopped.code(), "cancelled");
    assert_eq!(stopped.stage(), DriverStage::Generation);
    assert_eq!(stopped.kind(), OutcomeKind::Cancelled);
    assert_eq!(stopped.fsl_category(), Some(Category::Incomplete));
    assert!(stopped.to_string().contains("Stopped"));
}

#[trace("FR-001-AC-22", "FR-009-AC-26")]
#[test]
fn fsl_lifecycle_and_binding_stops_keep_their_stage_and_native_cause() {
    let compile = DriverRefusal::CompileStopped {
        stage: fsl_replay_spine::spine::SpineStage::Check,
        stop: Stop::Physical(PhysicalStop::Capacity {
            requested: Needed::AtLeast(19),
        }),
    };
    assert_eq!(
        compile.stage(),
        DriverStage::Compile(fsl_replay_spine::spine::SpineStage::Check)
    );
    assert_eq!(compile.code(), "resource_exhausted");
    assert_eq!(compile.kind(), OutcomeKind::Limit);
    assert_eq!(compile.fsl_category(), Some(Category::Incomplete));

    let bindings = DriverRefusal::BindingsStopped(Stop::ValueLimit {
        limit: filament_exact::LimitKind::TextInputBytes,
        bound: 8,
        needed: Needed::Exact(9),
    });
    assert_eq!(bindings.stage(), DriverStage::BindingsExport);
    assert_eq!(bindings.code(), "stage_limit_exceeded");
    assert_eq!(bindings.kind(), OutcomeKind::Limit);
    assert!(bindings.to_string().contains("needed: Exact(9)"));
}

#[trace("FR-001-AC-22")]
#[test]
fn package_item_stop_records_keep_code_kind_category_and_stage() {
    use filament_exact::CancelCause;
    use fsl_foundation::stop_record::StopRecord;

    let limit = DriverRefusal::PackageItemStopped(Box::new(StopRecord::search_limit(
        "expansion.max_candidates",
        4,
        9,
    )));
    assert_eq!(limit.code(), "stage_limit_exceeded");
    assert_eq!(limit.kind(), OutcomeKind::Limit);
    assert_eq!(limit.fsl_category(), Some(Category::Incomplete));
    assert_eq!(limit.stage(), DriverStage::Generation);

    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let interrupted =
            DriverRefusal::PackageItemStopped(Box::new(StopRecord::interruption(cause)));
        assert_eq!(interrupted.code(), "cancelled");
        assert_eq!(interrupted.kind(), OutcomeKind::Cancelled);
        assert_eq!(interrupted.fsl_category(), Some(Category::Incomplete));
        assert_eq!(interrupted.stage(), DriverStage::Generation);
    }
}

#[trace("FR-001-AC-5")]
#[test]
fn current_owner_boundary_extension_keeps_native_code_and_cause() {
    use fsl_replay_spine::spine::CompileRefusal;
    let native =
        fsl_semantics_library::library::extension::ExtensionRefusal::DefinitionCycle(Vec::new());
    let refusal = DriverRefusal::Compile(Box::new(CompileRefusal::Extension(native.clone())));
    assert_eq!(refusal.code(), "invalid_package/definition-cycle");
    assert_eq!(
        refusal.to_string(),
        CompileRefusal::Extension(native).to_string()
    );
}

fn node_id(name: &str) -> CheckedNodeId {
    serde_json::from_value(serde_json::json!({
        "package": "pkg",
        "path": [name],
        "ordinal": 0,
    }))
    .expect("a structural node identity")
}

fn loci(path: Option<&str>) -> Vec<CheckedPackageRefusalLocation> {
    vec![CheckedPackageRefusalLocation {
        path: path.map(|path| JsonPointer::parse(path).expect("a valid pointer")),
        source_region: None,
    }]
}

// Typed upstream-error projections, not admission or solver-origin fixtures.
#[trace("TC-004", "FR-001-AC-5")]
#[test]
fn new_oracle_failures_preserve_code_kind_stage_and_exact_payload() {
    use filament_exact::{Needed, PhysicalStop, Stop};
    use filament_semantic_value::declaration::{
        DeclarationCause, EnvironmentFailure, InvalidDeclaration,
    };
    use filament_semantic_value::semantic_node::{InvalidSemanticGraph, SemanticGraphCause};

    let cases = [
        (
            OracleGenerationError::ContextPackageMismatch {
                expected: "expected-package".into(),
                actual: "other-package".to_owned(),
            },
            "invalid-request",
            OutcomeKind::Refused,
        ),
        (
            OracleGenerationError::EnumReconstruction(InvalidSemanticGraph {
                cause: SemanticGraphCause::NonCanonicalPreimage,
            }),
            "invalid_package",
            OutcomeKind::Refused,
        ),
        (
            OracleGenerationError::EnvironmentAdmission(EnvironmentFailure::Refused(
                InvalidDeclaration {
                    declaration: "Repeated".to_owned(),
                    cause: DeclarationCause::DuplicateKey,
                },
            )),
            "invalid_package",
            OutcomeKind::Refused,
        ),
        (
            OracleGenerationError::Stopped(Stop::Physical(PhysicalStop::Allocation {
                requested_bytes: 23,
            })),
            "resource_exhausted",
            OutcomeKind::Limit,
        ),
        (
            OracleGenerationError::Stopped(Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::AtLeast(31),
            })),
            "resource_exhausted",
            OutcomeKind::Limit,
        ),
    ];
    for (error, code, kind) in cases {
        let payload = format!("{error:?}");
        let refusal = DriverRefusal::Generation(RoutedGenerationError::ContractScalar(Box::new(
            ContractScalarError::Oracle(error.clone()),
        )));
        assert_eq!(refusal.code(), code, "{error:?}");
        assert_eq!(refusal.kind(), kind, "{error:?}");
        assert_eq!(refusal.stage(), DriverStage::Generation, "{error:?}");
        assert!(
            refusal.to_string().contains(&payload),
            "{refusal}: missing {payload}"
        );
        if matches!(
            &error,
            OracleGenerationError::Stopped(Stop::Physical(
                PhysicalStop::Allocation { .. } | PhysicalStop::Capacity { .. }
            ))
        ) {
            assert!(!refusal.to_string().contains("configured_bound"));
        }
        assert!(matches!(&refusal, DriverRefusal::Generation(
                RoutedGenerationError::ContractScalar(inner)
            ) if matches!(inner.as_ref(), ContractScalarError::Oracle(actual) if *actual == error)));
    }
}

#[trace("TC-004", "FR-001-AC-5", "FR-001-AC-22")]
#[test]
fn new_reader_causes_preserve_the_entire_typed_projection() {
    // The driver projects the supplied code; it does not reclassify an
    // owner's cause/code pairing or construct an admitted package here.
    let cases = [
        (
            CheckedPackageRefusalCause::NonBooleanRoot,
            "non-boolean-root",
        ),
        (
            CheckedPackageRefusalCause::MissingTimedModel,
            "missing-timed-model",
        ),
        (
            CheckedPackageRefusalCause::TimedNodeReference,
            "timed-node-reference",
        ),
        (
            CheckedPackageRefusalCause::DuplicateClockPlace,
            "duplicate-clock-place",
        ),
        (
            CheckedPackageRefusalCause::MalformedClockPlace,
            "malformed-clock-place",
        ),
        (
            CheckedPackageRefusalCause::InvalidTimeQuantity,
            "invalid-time-quantity",
        ),
        (
            CheckedPackageRefusalCause::ClockWithoutDenseTime,
            "clock-without-dense-time",
        ),
        (CheckedPackageRefusalCause::StaleNodeKey, "stale-node-key"),
    ];
    for (cause, spelling) in cases {
        let projection = ContractPackageRefusalProjection {
            code: CheckedPackageRefusalCode::InvalidPackage,
            loci: loci(Some("/package/nodes/0")),
            cause: Some(cause),
            locus: Some(node_id("node")),
            contract_version: Some("2.0.0".to_owned()),
            document_pointer: Some("/package/nodes/0".to_owned()),
            extension_detail: None,
            protocol_detail: None,
        };
        let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadRefused {
            refusal: projection.clone(),
        });
        assert_eq!(refusal.code(), "invalid_package");
        assert_eq!(refusal.kind(), OutcomeKind::Refused);
        assert_eq!(refusal.stage(), DriverStage::PackageRead);
        assert_eq!(refusal.package_read_cause(), Some(spelling));
        assert_eq!(refusal.package_read_refusal_projection(), Some(&projection));
        assert!(refusal.to_string().contains(&format!("{cause:?}")));
    }
}

#[trace("FR-001-AC-16")]
#[test]
fn excluded_package_position_is_an_internal_join_fault_at_every_cg_boundary() {
    let node_id = node_id("node");
    let excluded = PackageRequestError::ExcludedDriverIndex {
        request_index: 1,
        node_id,
    };
    let direct = DriverRefusal::from(ContractNegotiationError::Package(excluded.clone()));
    assert_eq!(direct.code(), "runtime_invariant");
    assert_eq!(direct.stage(), DriverStage::Negotiation);
    assert_eq!(direct.kind(), OutcomeKind::Fault);
    for error in [
        RoutedGenerationError::Package(excluded.clone()),
        RoutedGenerationError::ContractScalar(Box::new(ContractScalarError::Request(
            excluded.clone(),
        ))),
        RoutedGenerationError::ContractScalar(Box::new(ContractScalarError::Oracle(
            OracleGenerationError::PackageRequest(excluded.clone()),
        ))),
    ] {
        let refusal = DriverRefusal::Generation(error);
        assert_eq!(refusal.code(), "runtime_invariant");
        assert_eq!(refusal.stage(), DriverStage::Generation);
        assert_eq!(refusal.kind(), OutcomeKind::Fault);
    }
}

#[trace("FR-001-AC-16")]
#[test]
fn envelope_item_count_maps_to_typed_settlement_fault() {
    let refusal = DriverRefusal::from(ContractNegotiationError::EnvelopeItemCount {
        requested: 2,
        supplied: 1,
    });
    assert!(matches!(
        refusal,
        DriverRefusal::Fault(DriverFault::SettlementCount {
            requested: 2,
            settled: 1
        })
    ));
}

#[trace("FR-009-AC-6", "FR-009-AC-7")]
#[test]
fn native_runner_typed_refusal_keeps_cg_discriminant_and_class() {
    let refusal = DriverRefusal::ScalarNative(KaniScalarNativeError::OracleStop(
        ScalarOracleStopKind::IllTyped,
    ));
    assert_eq!(refusal.code(), "oracle_stop");
    assert_eq!(refusal.fsl_category(), None);
    assert_eq!(refusal.stage(), DriverStage::Replay);
    assert_eq!(refusal.kind(), OutcomeKind::Refused);
    assert_eq!(
        match &refusal {
            DriverRefusal::ScalarNative(error) => error.class(),
            _ => unreachable!("test constructed the scalar-native refusal"),
        },
        KaniScalarNativeErrorClass::CompletionRefusal
    );

    let fault = DriverRefusal::ScalarNative(KaniScalarNativeError::DependencyLock {
        expected: "owner".to_owned(),
        actual: None,
    });
    assert_eq!(fault.code(), "dependency_lock");
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.stage(), DriverStage::Replay);
}

#[test]
#[trace("FR-001-AC-16", "TC-006")]
fn excluded_generation_index_is_an_internal_join_fault() {
    let node_id = node_id("node");
    let refusal = DriverRefusal::Generation(RoutedGenerationError::ExcludedDriverIndex {
        request_index: 1,
        node_id: node_id.clone(),
    });
    assert_eq!(refusal.code(), "runtime_invariant");
    assert_eq!(refusal.kind(), OutcomeKind::Fault);
    assert_eq!(refusal.stage(), DriverStage::Generation);
    assert!(refusal.to_string().contains("request item 1"));
    assert!(refusal.to_string().contains("excluded"));
}

#[test]
fn empty_backend_identity_preserves_fsl_code_and_category() {
    let refusal = DriverRefusal::EmptyBackendIdentity(EmptyBackendIdentity);
    assert_eq!(
        refusal.code(),
        fsl_foundation::Code::InvalidIdentifier.as_str()
    );
    assert_eq!(refusal.fsl_category(), Some(Category::Refusal));
    assert_eq!(refusal.kind(), OutcomeKind::Refused);
    assert_eq!(refusal.stage(), DriverStage::Registry);
}

#[trace("TC-004", "FR-001-AC-22")]
#[test]
fn reader_timed_and_semantic_refusals_keep_distinct_typed_payloads() {
    for (code, cause, expected_code, expected_cause) in [
        (
            CheckedPackageRefusalCode::InvalidTimedModel,
            CheckedPackageRefusalCause::InvalidTaskSet,
            "invalid_timed_model",
            "invalid-task-set",
        ),
        (
            CheckedPackageRefusalCode::InvalidSemanticGraph,
            CheckedPackageRefusalCause::InvalidSemanticGraph,
            "invalid_semantic_graph",
            "invalid-semantic-graph",
        ),
        (
            CheckedPackageRefusalCode::IllTyped,
            CheckedPackageRefusalCause::UnitMismatch,
            "ill_typed",
            "unit-mismatch",
        ),
    ] {
        let projection = ContractPackageRefusalProjection {
            code,
            cause: Some(cause),
            loci: loci(Some("/package/semantic_graph")),
            locus: Some(node_id("task")),
            contract_version: Some("2.0.0".to_owned()),
            document_pointer: Some("/package/semantic_graph".to_owned()),
            extension_detail: None,
            protocol_detail: None,
        };
        let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadRefused {
            refusal: projection.clone(),
        });
        assert_eq!(refusal.code(), expected_code);
        assert_eq!(refusal.package_read_cause(), Some(expected_cause));
        assert_eq!(refusal.kind(), OutcomeKind::Refused);
        assert_eq!(refusal.stage(), DriverStage::PackageRead);
        assert_eq!(refusal.package_read_refusal_projection(), Some(&projection));
        let diagnostic = refusal
            .package_read_diagnostic()
            .expect("a reader refusal has its diagnostic");
        assert_eq!(diagnostic.code(), expected_code);
        assert_eq!(diagnostic.cause(), Some(expected_cause));
        assert_eq!(diagnostic.locus(), projection.locus.as_ref());
        assert_eq!(
            serde_json::to_value(cause).expect("the typed cause serializes"),
            serde_json::json!(expected_cause)
        );
    }
}

#[trace("TC-004", "FR-001-AC-5")]
#[test]
fn unit_list_refusals_retain_the_owner_cause_and_intake_stage() {
    use fsl_replay_base::outcome::spine_stage::SpineStage;
    use fsl_replay_spine::spine::{CompileRefusal, UnitListRefusal};
    let cases = [
        (UnitListRefusal::Empty, "invalid_package/invalid-value"),
        (
            UnitListRefusal::DuplicateOwner {
                first: 0,
                second: 1,
                authority: "test".to_owned(),
                identity: "unit".to_owned(),
            },
            "invalid_package/conflicting-definition",
        ),
        (
            UnitListRefusal::SiblingImport {
                identity: "sibling".to_owned(),
                unit: Box::new(fsl_foundation::SourceIdentity::new("test", "sibling")),
                region: None,
            },
            "missing_import/missing-selection",
        ),
    ];
    for (cause, expected_code) in cases {
        let refusal = DriverRefusal::Compile(Box::new(CompileRefusal::UnitList(cause.clone())));
        assert_eq!(refusal.code(), expected_code);
        assert_eq!(refusal.stage(), DriverStage::Compile(SpineStage::Intake));
        assert_eq!(refusal.kind(), OutcomeKind::Refused);
        let DriverRefusal::Compile(actual) = refusal else {
            panic!("the owner refusal must remain typed");
        };
        let CompileRefusal::UnitList(actual) = *actual else {
            panic!("the unit-list payload must remain typed");
        };
        assert_eq!(actual, cause);
    }
}

#[trace("TC-004", "FR-001-AC-22")]
#[test]
fn cg_package_read_refusal_preserves_projection_and_maps_its_typed_code_and_cause() {
    let projection = ContractPackageRefusalProjection {
        code: CheckedPackageRefusalCode::WrongSnapshot,
        loci: loci(Some("/package/dependencies/0")),
        cause: Some(CheckedPackageRefusalCause::WrongObservation),
        locus: Some(node_id("node")),
        contract_version: Some("2.0.0".to_owned()),
        document_pointer: Some("/package/dependencies/0".to_owned()),
        extension_detail: None,
        protocol_detail: None,
    };
    let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadRefused {
        refusal: projection.clone(),
    });

    assert_eq!(refusal.code(), "wrong_snapshot");
    assert_eq!(refusal.package_read_cause(), Some("wrong-observation"));
    assert_eq!(refusal.fsl_category(), Some(Category::Refusal));
    assert_eq!(refusal.kind(), OutcomeKind::Refused);
    assert_eq!(refusal.stage(), DriverStage::PackageRead);
    assert_eq!(refusal.package_read_refusal_projection(), Some(&projection));
    let diagnostic = refusal.package_read_diagnostic().unwrap();
    assert_eq!(diagnostic.code(), "wrong_snapshot");
    assert_eq!(diagnostic.cause(), Some("wrong-observation"));
    assert_eq!(diagnostic.category(), Category::Refusal);
    assert_eq!(diagnostic.stage(), DriverStage::PackageRead);
    assert_eq!(
        diagnostic.location(),
        Some(&super::PackageReadLocation::JsonPath(
            "/package/dependencies/0".to_owned()
        ))
    );
    assert_eq!(diagnostic.locus(), projection.locus.as_ref());
    assert!(matches!(
        refusal,
        DriverRefusal::PackageRead(failure)
            if matches!(failure.source(), EnvelopeRefusal::ContractPackageReadRefused { .. })
    ));

    let projection_without_optional_payloads = ContractPackageRefusalProjection {
        code: CheckedPackageRefusalCode::MalformedWire,
        loci: loci(None),
        cause: None,
        locus: None,
        contract_version: None,
        document_pointer: None,
        extension_detail: None,
        protocol_detail: None,
    };
    let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadRefused {
        refusal: projection_without_optional_payloads.clone(),
    });
    assert_eq!(refusal.code(), "malformed_wire");
    assert_eq!(refusal.package_read_cause(), None);
    let diagnostic = refusal.package_read_diagnostic().unwrap();
    assert_eq!(diagnostic.code(), "malformed_wire");
    assert_eq!(diagnostic.cause(), None);
    assert_eq!(diagnostic.location(), None);
    assert_eq!(diagnostic.locus(), None);
    assert_eq!(
        refusal.package_read_refusal_projection(),
        Some(&projection_without_optional_payloads)
    );

    let invalid_value_projection = ContractPackageRefusalProjection {
        code: CheckedPackageRefusalCode::InvalidPackage,
        loci: loci(Some("/package/cause")),
        cause: Some(CheckedPackageRefusalCause::InvalidValue),
        locus: None,
        contract_version: None,
        document_pointer: Some("/package/cause".to_owned()),
        extension_detail: None,
        protocol_detail: None,
    };
    let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadRefused {
        refusal: invalid_value_projection,
    });
    assert_eq!(refusal.code(), "invalid_package");
    assert_eq!(refusal.package_read_cause(), Some("invalid-value"));
}

#[trace("TC-004", "FR-001-AC-22")]
#[test]
fn cg_package_read_incomplete_maps_each_size_limit_and_faults_diagnostics() {
    let cases = [
        (
            CheckedPackageLimit::Bytes,
            "input-bytes-exceeded",
            "CheckedPackageReadLimits.bytes",
        ),
        (
            CheckedPackageLimit::Nodes,
            "node-count-exceeded",
            "CheckedPackageReadLimits.nodes",
        ),
        (
            CheckedPackageLimit::Edges,
            "edge-count-exceeded",
            "CheckedPackageReadLimits.edges",
        ),
        (
            CheckedPackageLimit::Occurrences,
            "occurrence-count-exceeded",
            "CheckedPackageReadLimits.occurrences",
        ),
    ];
    for (limit_kind, cause, setting) in cases {
        let source_path =
            (limit_kind != CheckedPackageLimit::Bytes).then(|| "/reader/path".to_owned());
        let projection = ContractPackageIncompleteProjection {
            limit_kind,
            limit: 10,
            consumed: 11,
            path: source_path.clone(),
        };
        let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadIncomplete {
            incomplete: projection.clone(),
        });
        assert_eq!(refusal.code(), "stage_limit_exceeded");
        assert_eq!(refusal.fsl_category(), Some(Category::Incomplete));
        assert_eq!(refusal.kind(), OutcomeKind::Limit);
        assert_eq!(refusal.stage(), DriverStage::PackageRead);
        let diagnostic = refusal.package_read_diagnostic().unwrap();
        assert_eq!(diagnostic.code(), "stage_limit_exceeded");
        assert_eq!(diagnostic.cause(), Some(cause));
        assert_eq!(diagnostic.category(), Category::Incomplete);
        assert_eq!(diagnostic.stage(), DriverStage::PackageRead);
        assert_eq!(
            diagnostic.location(),
            source_path
                .as_ref()
                .map(|path| super::PackageReadLocation::JsonPath(path.clone()))
                .as_ref()
        );
        assert_eq!(diagnostic.locus(), None);
        assert_eq!(
            refusal.package_read_limit(),
            Some(super::PackageReadLimit {
                cause,
                setting,
                bound: 10,
                actual: 11,
                path: source_path,
            })
        );
        assert!(matches!(
            &refusal,
            DriverRefusal::PackageRead(failure)
                if matches!(failure.source(), EnvelopeRefusal::ContractPackageReadIncomplete { incomplete } if incomplete == &projection)
        ));
    }

    let projection = ContractPackageIncompleteProjection {
        limit_kind: CheckedPackageLimit::Diagnostics,
        limit: 10,
        consumed: 11,
        path: Some("/diagnostics".to_owned()),
    };
    let refusal = DriverRefusal::from(EnvelopeRefusal::ContractPackageReadIncomplete {
        incomplete: projection.clone(),
    });
    assert_eq!(refusal.code(), "runtime_invariant");
    assert_eq!(refusal.kind(), OutcomeKind::Fault);
    assert_eq!(refusal.stage(), DriverStage::PackageRead);
    assert!(refusal.package_read_diagnostic().is_none());
    assert!(matches!(
        refusal,
        DriverRefusal::Fault(DriverFault::PackageReadDiagnostics(incomplete))
            if incomplete == projection
    ));
}

#[trace("FR-001-AC-5")]
#[test]
fn repeated_manifest_backend_identity_is_a_negotiation_fault() {
    let refusal = DriverRefusal::from(EnvelopeRefusal::ManifestRepeatsBackendIdentity {
        identity: "plugin:example".to_owned(),
    });

    assert_eq!(
        refusal.code(),
        fsl_foundation::Code::RuntimeInvariant.as_str()
    );
    assert_eq!(refusal.stage(), DriverStage::Negotiation);
    assert_eq!(refusal.kind(), OutcomeKind::Fault);
    assert_eq!(
        refusal.to_string(),
        "internal fault: CG negotiation manifest repeats backend identity `plugin:example`"
    );
    assert!(!refusal.to_string().contains("invalid_capability"));
}

/// Trace: FR-001-AC-5
#[test]
fn routed_generation_invariant_errors_are_generation_faults() {
    for (error, message) in [
            (
                RoutedGenerationError::ExcludedDriverIndex {
                    request_index: 1,
                    node_id: node_id("node"),
                },
                format!(
                    "CG generation refused the routed items: request item 1 targets excluded driver position {:?}",
                    node_id("node")
                ),
            ),
            (
                RoutedGenerationError::DuplicateHarness {
                    harness: HarnessPath {
                        module: ModuleSymbol::try_from("subject").expect("valid module"),
                        harness: HarnessSymbol::try_from("proof").expect("valid harness"),
                    },
                },
                "CG generation refused the routed items: Kani harness `subject::proof` is emitted more than once".to_owned(),
            ),
            (
                RoutedGenerationError::KaniRecordCountMismatch {
                    records: 1,
                    items: 2,
                },
                "CG generation refused the routed items: Kani returned 1 record(s) for 2 item(s)".to_owned(),
            ),
            (
                RoutedGenerationError::KaniDuplicatePositionOutOfRange {
                    first_index: 3,
                    items: 2,
                },
                "CG generation refused the routed items: Kani duplicate position 3 is outside 2 item(s)".to_owned(),
            ),
        ] {
            let refusal = DriverRefusal::Generation(error);
            assert_eq!(refusal.code(), "runtime_invariant");
            assert_eq!(refusal.kind(), OutcomeKind::Fault);
            assert_eq!(refusal.stage(), DriverStage::Generation);
            assert_eq!(refusal.to_string(), message);
        }
}

/// FR-001-AC-5 (TC-004): an internal fault is its own outcome kind, with
/// code `runtime_invariant`, never a refusal.
#[test]
fn tc_004_a_fault_is_an_internal_fault_with_runtime_invariant() {
    let fault = DriverRefusal::Fault(DriverFault::SupportedOutsideCandidates {
        request_index: 0,
        backend: "kani".to_owned(),
    });
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Negotiation);

    let fault = DriverRefusal::Fault(DriverFault::VocabularyMismatch {
        label: "new-kind".to_owned(),
    });
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Conversion);

    let fault = DriverRefusal::Generation(RoutedGenerationError::DuplicateRequestIndex {
        request_index: 0,
    });
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Generation);

    // IR-294: a whole-generation FR-014 oracle failure the driver never
    // produces is still an internal fault, not a refusal: an unknown
    // Contract Runtime variant and a claim-map serialization failure.
    let fault = DriverRefusal::Generation(RoutedGenerationError::ContractScalar(Box::new(
        ContractScalarError::Oracle(OracleGenerationError::UnknownRuntimeVariant {
            enum_name: "IntegerDomain",
        }),
    )));
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Generation);

    let fault = DriverRefusal::Generation(RoutedGenerationError::ContractScalar(Box::new(
        ContractScalarError::Oracle(OracleGenerationError::ClaimMapSerialization),
    )));
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Generation);

    // A routed item naming a node the checked package does not hold is
    // an E4/E5 inconsistency, not a caller input: every item's node
    // comes from the same package's own `requirements()`, so only a
    // broken invariant between emission and admission reaches this.
    let fault = DriverRefusal::Fault(DriverFault::UnknownNode {
        request_index: 1,
        node: test_node("pkg", "n"),
    });
    assert_eq!(fault.kind(), OutcomeKind::Fault);
    assert_eq!(fault.code(), "runtime_invariant");
    assert_eq!(fault.stage(), DriverStage::Generation);
}

/// FR-001-AC-5 (TC-004): E5's reader limit and CG's Kani item ceiling
/// are limit refusals.
#[test]
fn tc_004_handoff_and_generation_limits_are_limits() {
    let limit = DriverRefusal::HandoffLimit(CheckedPackageIncomplete {
        limit_kind: CheckedPackageLimit::Bytes,
        limit: 1,
        consumed: 2,
        path: None,
    });
    assert_eq!(limit.kind(), OutcomeKind::Limit);
    assert_eq!(limit.code(), "stage_limit_exceeded");
    assert_eq!(limit.stage(), DriverStage::Handoff);

    let limit = DriverRefusal::Generation(RoutedGenerationError::Kani(
        KaniObligationError::TooManyItems { count: 9 },
    ));
    assert_eq!(limit.kind(), OutcomeKind::Limit);
    assert_eq!(limit.code(), "resource_exhausted");
    assert_eq!(limit.stage(), DriverStage::Generation);

    // IR-294: an oversized generated oracle source is a limit, the same
    // as the Kani item ceiling.
    let limit = DriverRefusal::Generation(RoutedGenerationError::ContractScalar(Box::new(
        ContractScalarError::Oracle(OracleGenerationError::SourceTooLarge {
            bytes: 2,
            limit: 1,
            setting: "cg.scalar.source_bytes",
        }),
    )));
    assert_eq!(limit.kind(), OutcomeKind::Limit);
    assert_eq!(limit.code(), "resource_exhausted");
    assert_eq!(limit.stage(), DriverStage::Generation);
}

fn generation(error: OracleGenerationError) -> DriverRefusal {
    DriverRefusal::Generation(RoutedGenerationError::ContractScalar(Box::new(
        ContractScalarError::Oracle(error),
    )))
}

fn refused_package() -> Box<filament_contract_model::CheckedPackageRefusal> {
    use filament_contract_model::{
        CheckedPackageEvidence, CheckedPackageReadLimits, CheckedPackageV2,
        CheckedPackageV2ReadResult,
    };
    match CheckedPackageV2::read(
        b"{",
        CheckedPackageReadLimits::bounded(),
        &CheckedPackageEvidence::new(),
    ) {
        CheckedPackageV2ReadResult::Refused(refusal) => Box::new(refusal),
        other => panic!("malformed bytes must be refused: {other:?}"),
    }
}

fn incomplete(limit_kind: CheckedPackageLimit) -> Box<CheckedPackageIncomplete> {
    Box::new(CheckedPackageIncomplete {
        limit_kind,
        limit: 1,
        consumed: 2,
        path: None,
    })
}

/// The six Kani-harness oracle failures a test can build, each with the
/// code, kind and message fragment that belongs to it alone.
fn kani_oracle_cases() -> Vec<(
    &'static str,
    OracleGenerationError,
    &'static str,
    OutcomeKind,
    &'static str,
)> {
    vec![
        (
            "KaniInputSerialization",
            OracleGenerationError::KaniInputSerialization,
            "runtime_invariant",
            OutcomeKind::Fault,
            "inputs could not be serialized",
        ),
        (
            "KaniInputDecoding",
            OracleGenerationError::KaniInputDecoding,
            "runtime_invariant",
            OutcomeKind::Fault,
            "inputs could not be decoded",
        ),
        (
            "KaniReaderRefused",
            OracleGenerationError::KaniReaderRefused(refused_package()),
            "runtime_invariant",
            OutcomeKind::Fault,
            "reader refused the retained package",
        ),
        (
            "KaniReaderCatalogUnavailable",
            OracleGenerationError::KaniReaderCatalogUnavailable(Box::new(
                filament_contract_model::CatalogReadError::new("operations/0", "unreadable"),
            )),
            "runtime_invariant",
            OutcomeKind::Fault,
            "could not read its operation catalog",
        ),
        (
            "KaniReaderIncomplete",
            OracleGenerationError::KaniReaderIncomplete(incomplete(CheckedPackageLimit::Bytes)),
            "stage_limit_exceeded",
            OutcomeKind::Limit,
            "reader stopped at a limit",
        ),
        (
            "KaniOwnerPathRefused",
            OracleGenerationError::KaniOwnerPathRefused {
                code: CheckedFunctionErrorCode::SelectionRefused,
            },
            "runtime_invariant",
            OutcomeKind::Fault,
            "owner path refused",
        ),
        (
            "KaniUnsupportedBody",
            OracleGenerationError::KaniUnsupportedBody {
                reason: KaniUnsupportedReason::BodyShape,
            },
            "invalid-request",
            OutcomeKind::Refused,
            "not a supported integer scalar operator",
        ),
        (
            "KaniNestedCallBody",
            OracleGenerationError::KaniNestedCallBody {
                function: node_id("f"),
            },
            "invalid-request",
            OutcomeKind::Refused,
            "nested-call body",
        ),
    ]
}

fn assert_case(
    name: &str,
    error: OracleGenerationError,
    code: &str,
    kind: OutcomeKind,
    fragment: &str,
) {
    let refusal = generation(error);
    assert_eq!(refusal.code(), code, "{name} code");
    assert_eq!(refusal.kind(), kind, "{name} kind");
    assert_eq!(refusal.stage(), DriverStage::Generation, "{name} stage");
    assert!(
        refusal.to_string().contains(fragment),
        "{name} message: {refusal}"
    );
}

macro_rules! kani_oracle_case_test {
    ($test:ident, $name:literal) => {
        #[trace("TC-007", "FR-001-AC-24")]
        #[test]
        fn $test() {
            let (name, error, code, kind, fragment) = kani_oracle_cases()
                .into_iter()
                .find(|case| case.0 == $name)
                .expect("the case table names this variant");
            assert_case(name, error, code, kind, fragment);
        }
    };
}

kani_oracle_case_test!(
    kani_input_serialization_is_a_runtime_invariant_fault,
    "KaniInputSerialization"
);
kani_oracle_case_test!(
    kani_input_decoding_is_a_runtime_invariant_fault,
    "KaniInputDecoding"
);
kani_oracle_case_test!(
    kani_reader_refused_is_a_runtime_invariant_fault,
    "KaniReaderRefused"
);
kani_oracle_case_test!(
    kani_reader_catalog_unavailable_is_a_runtime_invariant_fault,
    "KaniReaderCatalogUnavailable"
);
kani_oracle_case_test!(
    kani_reader_incomplete_is_a_stage_limit,
    "KaniReaderIncomplete"
);
kani_oracle_case_test!(
    kani_owner_path_refused_is_its_own_refusal,
    "KaniOwnerPathRefused"
);
kani_oracle_case_test!(
    kani_unsupported_body_is_an_invalid_request,
    "KaniUnsupportedBody"
);
kani_oracle_case_test!(
    kani_nested_call_body_is_an_invalid_request,
    "KaniNestedCallBody"
);

/// A reader that reaches the diagnostics budget is the driver's fault; any
/// other reader limit is a stage limit.
#[trace("TC-007", "FR-001-AC-24")]
#[test]
fn kani_reader_diagnostics_limit_is_a_fault_and_other_limits_are_limits() {
    assert_case(
        "diagnostics",
        OracleGenerationError::KaniReaderIncomplete(incomplete(CheckedPackageLimit::Diagnostics)),
        "runtime_invariant",
        OutcomeKind::Fault,
        "reader stopped at a limit",
    );
}

/// The owner-path code decides the refusal: a join the driver built
/// breaking is a fault, FSL not issuing a selection is the request's.
#[trace("TC-007", "FR-001-AC-24")]
#[test]
fn kani_owner_path_code_decides_fault_or_request_refusal() {
    for (code, expected, kind) in [
        (
            CheckedFunctionErrorCode::OwnerIdentityMismatch,
            "runtime_invariant",
            OutcomeKind::Fault,
        ),
        (
            CheckedFunctionErrorCode::FacadeLookup,
            "invalid-request",
            OutcomeKind::Refused,
        ),
    ] {
        let refusal = generation(OracleGenerationError::KaniOwnerPathRefused { code });
        assert_eq!(refusal.code(), expected, "{code:?}");
        assert_eq!(refusal.kind(), kind, "{code:?}");
        assert!(refusal.to_string().contains(&format!("{code:?}")));
    }
}

/// Merging two variants into one arm, or one message, fails here: every
/// buildable variant has a message no other variant has, and the unsupported
/// reasons are told apart.
#[trace("TC-007", "FR-001-AC-24")]
#[test]
fn kani_oracle_refusals_are_pairwise_distinct() {
    let mut messages = kani_oracle_cases()
        .into_iter()
        .map(|(_, error, ..)| generation(error).to_string())
        .collect::<Vec<_>>();
    for reason in [
        KaniUnsupportedReason::BodyShape,
        KaniUnsupportedReason::CompositeEqualityProofUnavailable,
        KaniUnsupportedReason::QualifiedName,
        KaniUnsupportedReason::SourceIndex,
    ] {
        messages
            .push(generation(OracleGenerationError::KaniUnsupportedBody { reason }).to_string());
    }
    // BodyShape appears twice by construction; the rest must be unique.
    messages.remove(messages.len() - 4);
    let unique = messages.iter().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(unique.len(), messages.len(), "{messages:?}");

    let composite_equality = generation(OracleGenerationError::KaniUnsupportedBody {
        reason: KaniUnsupportedReason::CompositeEqualityProofUnavailable,
    });
    assert_eq!(composite_equality.code(), "invalid-request");
    assert_eq!(composite_equality.kind(), OutcomeKind::Refused);
    assert!(composite_equality
        .to_string()
        .contains("composite equality has no fieldwise equality proof against Exact"));
}

fn requirement_occurrence() -> filament_contract_codegen::RequirementOccurrence {
    filament_contract_codegen::RequirementOccurrence {
        node_id: node_id("n"),
        role: filament_contract_model::CheckedOccurrenceRole::Expression,
        ordinal: 0,
    }
}

/// FR-020-AC-9: each mismatch CG names reaches the caller unchanged as a
/// Generation-stage `runtime_invariant` fault, with a message of its own.
#[trace("TC-034", "FR-020-AC-9")]
#[test]
fn every_requirement_record_mismatch_is_a_distinct_generation_fault() {
    use filament_contract_codegen::RequirementRecordMismatch as Mismatch;
    let occurrence = requirement_occurrence();
    let mismatches = vec![
        Mismatch::RequirementMissing,
        Mismatch::OccurrenceNotSelected,
        Mismatch::RecordMissing,
        Mismatch::ApplicationMismatch {
            selected: occurrence.clone(),
        },
        Mismatch::ResultBoundMismatch {
            item: node_id("a"),
            record: node_id("b"),
            selected: None,
        },
        Mismatch::ConversionContextMismatch {
            item: None,
            record: Some(occurrence.clone()),
            selected: None,
        },
        Mismatch::PathConditionMismatch {
            item: Vec::new(),
            record: Vec::new(),
        },
        Mismatch::GuardContextMissing {
            guard: requirement_occurrence(),
        },
    ];
    // A wildcard-free match: a ninth CG variant does not compile here until
    // it is added to the list above.
    let variant = |mismatch: &Mismatch| match mismatch {
        Mismatch::RequirementMissing => 0,
        Mismatch::OccurrenceNotSelected => 1,
        Mismatch::RecordMissing => 2,
        Mismatch::ApplicationMismatch { .. } => 3,
        Mismatch::ResultBoundMismatch { .. } => 4,
        Mismatch::ConversionContextMismatch { .. } => 5,
        Mismatch::PathConditionMismatch { .. } => 6,
        Mismatch::GuardContextMissing { .. } => 7,
    };
    let covered = mismatches
        .iter()
        .map(variant)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(covered, (0..8).collect(), "every variant is exercised");
    let mut messages = std::collections::BTreeSet::new();
    for mismatch in mismatches {
        let refusal = DriverRefusal::Generation(RoutedGenerationError::RequirementRecord {
            request_index: 3,
            occurrence: Some(occurrence.clone()),
            mismatch: Box::new(mismatch.clone()),
        });
        assert_eq!(refusal.code(), "runtime_invariant", "{mismatch:?}");
        assert_eq!(refusal.stage(), DriverStage::Generation, "{mismatch:?}");
        assert_eq!(refusal.kind(), OutcomeKind::Fault, "{mismatch:?}");
        assert!(
            matches!(&refusal, DriverRefusal::Generation(
                    RoutedGenerationError::RequirementRecord { request_index: 3, mismatch: kept, .. })
                    if **kept == mismatch),
            "{mismatch:?} is kept unchanged"
        );
        let message = refusal.to_string();
        assert!(message.contains("request item 3"), "{message}");
        assert!(messages.insert(message), "{mismatch:?} has its own message");
    }
    assert_eq!(messages.len(), 8);
}

/// FR-020: the driver's own record faults are Generation-stage
/// `runtime_invariant` faults and name their record.
#[trace("TC-034", "FR-020-AC-4", "FR-020-AC-14")]
#[test]
fn requirement_record_faults_are_generation_runtime_invariants() {
    let key = |name: &str| test_occurrence(name, "expression");
    let faults = [
        DriverFault::RequirementRecordAbsent {
            request_index: 2,
            occurrence: key("a"),
        },
        DriverFault::RequirementRecordUnresolved {
            occurrence: key("a"),
            cause: super::RequirementRecordUnresolvedCause::UnknownNode {
                node: key("a").node().clone(),
            },
        },
        DriverFault::RequirementRecordUnresolved {
            occurrence: key("a"),
            cause: super::RequirementRecordUnresolvedCause::UnknownOccurrenceRole {
                role: "nope".to_owned(),
            },
        },
    ];
    let mut messages = std::collections::BTreeSet::new();
    for fault in faults {
        let refusal = DriverRefusal::Fault(fault);
        assert_eq!(refusal.code(), "runtime_invariant");
        assert_eq!(refusal.stage(), DriverStage::Generation);
        assert_eq!(refusal.kind(), OutcomeKind::Fault);
        assert!(messages.insert(refusal.to_string()));
    }
}
