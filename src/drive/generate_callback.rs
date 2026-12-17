// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

use fsl_command::command::ClaimRoute;
use fsl_foundation::{Setting, SettingLimits};

/// Driver implementation of FSL's native-generate lifecycle callback.
///
/// The registry is borrowed from the same admitted provider set used to build
/// the CLI manifest, so candidate computation and the manifest passed to CG
/// share one registration snapshot.
pub struct GenerateDriver<'a> {
    registry: &'a AdmittedRegistry,
    generation_work_limit: u64,
    generation_storage_limit: u64,
}

impl<'a> GenerateDriver<'a> {
    /// Use the registry already admitted for this command invocation.
    pub fn new(
        registry: &'a AdmittedRegistry,
        limits: &fsl_command::command::CommandLimits,
    ) -> Self {
        let bounds = limits.bounds();
        let bound = |setting| {
            bounds
                .iter()
                .find_map(|(candidate, bound)| (*candidate == setting).then_some(*bound))
                .expect("generate CommandLimits exposes its native join bounds")
        };
        Self {
            registry,
            generation_work_limit: bound(Setting::I2WorkUnits),
            generation_storage_limit: bound(Setting::I2NativeJoinStorage),
        }
    }
}

/// Driver-owned lowering and negotiation state for FSL generation callbacks.
pub struct GeneratePreparedState {
    checked: Arc<CheckedPackageV2>,
    lowered: Option<LoweredDriverRequest>,
    descriptors: Vec<cg::NegotiationDescriptor>,
    items: Vec<RequirementItem>,
    request_indexes: Vec<usize>,
    generation_budget: NativeJoinBudget,
    cancel: Cancel,
}

struct PreparedPackageItems {
    checked: Arc<CheckedPackageV2>,
    items: Vec<Option<RequirementItem>>,
    selections: Vec<GenerateSelection>,
}

impl GeneratePrepared for GeneratePreparedState {
    fn checked_package(&self) -> &CheckedPackageV2 {
        &self.checked
    }
}

impl GenerateExecutor for GenerateDriver<'_> {
    type Prepared = GeneratePreparedState;

    #[implements("FSpec-FR-834-AC-1")]
    #[implements("FSpec-FR-834-AC-2")]
    #[implements("FSpec-FR-834-AC-6")]
    #[implements("FSpec-FR-834-AC-23")]
    fn prepare(
        &mut self,
        inputs: &mut GenerateAdmittedInputs,
        requested: &[GenerateRequestItem],
        cancel: &Cancel,
    ) -> GeneratePreparation<Self::Prepared> {
        let registry_entries = registry_entries(self.registry)?;
        let (checked, source_projection, package_projection, mut selected_items, mut selections) =
            match inputs {
                GenerateAdmittedInputs::Source(source) => {
                    let (checked, requirements, emitted) = self.prepare_source(source, cancel)?;
                    (
                        checked,
                        Some((requirements, source.subject(), emitted)),
                        None,
                        vec![None; requested.len()],
                        Vec::with_capacity(requested.len()),
                    )
                }
                GenerateAdmittedInputs::Package(package) => {
                    let prepared = self.prepare_package_items(package, requested, cancel)?;
                    (
                        prepared.checked,
                        None,
                        Some(package),
                        prepared.items,
                        prepared.selections,
                    )
                }
            };

        if let Some(cause) = cancel.cause() {
            return Err(incomplete_settlement(cause));
        }

        let rows = GeneratePackageRequirementRows::new(&checked);
        let mut generation_budget =
            NativeJoinBudget::new(self.generation_work_limit, self.generation_storage_limit);
        if let Some((requirements, subject, emitted)) = &source_projection {
            select_source_generate_items(
                self.registry,
                SourceRuleContext {
                    package: &checked,
                    rows: &rows,
                    emission: emitted.emission(),
                    requirements,
                    subject,
                    budget: &mut generation_budget,
                },
                requested,
                cancel,
                &mut selected_items,
                &mut selections,
            )?;
        }

        let request_indexes = selected_items
            .iter()
            .enumerate()
            .filter_map(|(request_index, item)| item.as_ref().map(|_| request_index))
            .collect::<Vec<_>>();
        let mut packed_items = Vec::with_capacity(request_indexes.len());
        for (packed_index, request_index) in request_indexes.iter().enumerate() {
            let Some(selected) = selected_items[*request_index].as_ref() else {
                return Err(internal_generate_settlement(
                    GenerateInvariant::SelectedRequestIndexLost,
                ));
            };
            let mut parts = selected.parts();
            parts.index = fsl_foundation::RequestIndex::new(packed_index);
            packed_items.push(RequirementItem::from_parts(
                parts,
                selected.candidates().clone(),
            ));
        }
        let partition = ExportPartition {
            bound_indices: (0..packed_items.len()).collect(),
            item_refusals: Vec::new(),
        };
        let lowered = if let Some((requirement_map, _, _)) = &source_projection {
            lower_driver_request(&checked, &packed_items, &partition, requirement_map)
        } else {
            let Some(package) = package_projection else {
                return Err(internal_generate_settlement(
                    GenerateInvariant::CheckedPackageLostAdmittedInputs,
                ));
            };
            lower_driver_request_with(&checked, &packed_items, &partition, || {
                project_package_requirements(
                    &checked,
                    &packed_items,
                    &partition,
                    &package.requirement_rows(),
                )
            })
        }
        .map_err(driver_refusal_settlement)?;
        let named_backends = request_indexes
            .iter()
            .map(|index| {
                requested[*index]
                    .backend
                    .as_deref()
                    .and_then(|name| BackendId::from_wire(name).ok())
            })
            .collect::<Vec<_>>();
        let manifests = self.registry.manifest_snapshot();
        let prepared_envelope = envelope(
            self.registry,
            manifests,
            &checked,
            &packed_items,
            &partition,
            &named_backends,
            &lowered,
        )
        .map_err(driver_refusal_settlement)?;
        let kinds = convert_backends(
            &FslCg,
            self.registry,
            &prepared_envelope.generation_descriptors,
        )
        .map_err(driver_refusal_settlement)?;
        let settlements = FslCg
            .negotiate(
                &checked,
                &lowered.contract_package,
                &lowered.positions,
                &prepared_envelope.envelope,
            )
            .map_err(|error| driver_refusal_settlement(DriverRefusal::from(*error)))?;
        if settlements.len() != partition.bound_indices.len() {
            return Err(internal_generate_settlement(
                GenerateInvariant::NegotiationSettlementCountMismatch,
            ));
        }
        let routed = route_supported(
            &FslCg,
            &settlements,
            &prepared_envelope.candidate_sets,
            &kinds,
        )
        .map_err(driver_refusal_settlement)?;
        for settlement in &settlements {
            let packed_index = settlement.request_index;
            let Some(index) = request_indexes.get(packed_index).copied() else {
                continue;
            };
            let Some(item) = requested.get(index) else {
                continue;
            };
            let request = prepared_envelope
                .envelope
                .items
                .get(packed_index)
                .ok_or_else(|| {
                    internal_generate_settlement(GenerateInvariant::EnvelopeOmittedRequestItem)
                })?;
            let cg_disposition = settlement
                .backend
                .as_ref()
                .map(|backend| backend.disposition.clone());
            // FR-834-AC-6: the diagnostic names the selected backend. A Kani form
            // refusal can only come from the selected Kani backend; otherwise the
            // diagnostic names the backend the request named, if any.
            let selected_backend = match &cg_disposition {
                Some(cg::SettlementDisposition::Unsupported {
                    cause:
                        cg::Cause::KaniFormRefused { .. } | cg::Cause::KaniStateFrameRefused { .. },
                }) => Some("kani".to_owned()),
                _ => item.backend.clone(),
            };
            let Some(cg_disposition) = cg_disposition else {
                // A function name has no table row: its locus is the packed
                // item's occurrence, as for a settled disposition below.
                let claim = rows.claim_context(&item.claim).ok();
                let locus = claim
                    .as_ref()
                    .map(GenerateClaimContext::occurrence)
                    .or_else(|| {
                        packed_items
                            .get(packed_index)
                            .map(RequirementItem::occurrence)
                    });
                selections[index] = GenerateSelection::Settled(
                    contract_model_refusal_settlement(
                        index,
                        item,
                        locus,
                        &settlement.admitted.record,
                    )
                    .map_err(internal_generate_settlement)?,
                );
                continue;
            };
            let diagnostic = crate::analyze::diagnostic_for_codegen_settlement(
                &prepared_envelope.generation_descriptors,
                match fsl_semantics_check::check::capability_from_wire(&item.kind) {
                    Ok(kind) => kind,
                    Err(_) => continue,
                },
                request,
                &cg_disposition,
            );
            let disposition: RouteDisposition = cg_disposition.into();
            // A table claim names its occurrence. A function name has no table
            // row: its locus is the occurrence `claim_route` resolved, which the
            // item packed for it carries (FSpec FR-834-AC-6).
            let claim = rows.claim_context(&item.claim).ok();
            let locus = claim
                .as_ref()
                .map(GenerateClaimContext::occurrence)
                .or_else(|| {
                    packed_items
                        .get(packed_index)
                        .map(RequirementItem::occurrence)
                });
            let diagnostic = diagnostic.map(|diagnostic| {
                GenerateDispositionDiagnostic::new(outcome_diagnostic(
                    diagnostic,
                    locus,
                    &item.claim,
                    item.target.as_str(),
                    selected_backend,
                ))
            });
            selections[index] = GenerateSelection::from_disposition(disposition, diagnostic)
                .map_err(|_| {
                    internal_generate_settlement(
                        GenerateInvariant::DispositionMissingTypedDiagnostic,
                    )
                })?;
        }
        // An FR-290 `supported` disposition is selected only after the route
        // step confirms it belongs to this item's admitted candidate set.
        for routed in routed {
            let index = request_indexes[routed.request_index];
            selections[index] = GenerateSelection::Selected {
                backend: routed.candidate.id().as_str().to_owned(),
            };
        }
        Ok((
            GeneratePreparedState {
                checked,
                lowered: Some(lowered),
                descriptors: prepared_envelope.generation_descriptors,
                items: packed_items,
                request_indexes,
                generation_budget,
                cancel: cancel.clone(),
            },
            selections,
            registry_entries.clone(),
        ))
    }

    #[implements("FSpec-FR-834-AC-1")]
    #[implements("FSpec-FR-834-AC-6")]
    fn generate_item(
        &mut self,
        prepared: &mut Self::Prepared,
        request_index: usize,
        item: &GenerateRequestItem,
        backend: &str,
        claim: &GenerateClaimContext,
    ) -> GenerateExecution {
        if item.target != GenerateTarget::ProofHarness {
            return GenerateExecution {
                settlement: GenerateSettlement::unsupported(selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    backend,
                    "the selected backend has no generator arm for this target",
                )),
                artifacts: Vec::new(),
            };
        }
        let Some(lowered) = prepared.lowered.as_ref() else {
            return internal_generate_execution(
                GenerateInvariant::CheckedPackageRouteMissingSourceLowering,
            );
        };
        let Some(packed_index) = prepared
            .request_indexes
            .iter()
            .position(|original| *original == request_index)
        else {
            return internal_generate_execution(
                GenerateInvariant::SelectedItemMissingPackedRequestPosition,
            );
        };
        let Some(request_item) = prepared.items.get(packed_index) else {
            return internal_generate_execution(
                GenerateInvariant::SelectedGenerateItemMissingLoweredRequirement,
            );
        };
        let Some(descriptor) = prepared
            .descriptors
            .iter()
            .find(|entry| entry.identity() == backend)
        else {
            return internal_generate_execution(GenerateInvariant::SelectedBackendAbsentManifest);
        };
        let Some(kani) = item.kani.as_ref() else {
            return internal_generate_execution(GenerateInvariant::ProofTargetMissingKaniContext);
        };
        let Some(node_id) = resolve_checked_node(
            checked_node_keys(&prepared.checked),
            request_item.node(),
            packed_index,
        )
        .ok()
        .cloned() else {
            return internal_generate_execution(
                GenerateInvariant::SelectedRequirementNodeAbsentStrictPackage,
            );
        };
        let Some(memory_bytes) = std::num::NonZeroU64::new(kani.memory_bytes) else {
            return internal_generate_execution(GenerateInvariant::AdmittedKaniMemoryCeilingZero);
        };
        let ceilings = cg::ProofCeilings {
            memory_bytes,
            wall_clock: std::time::Duration::from_millis(kani.wall_clock_ms),
        };
        let selected_occurrence = match super::checked_rule::checked_occurrence(
            &prepared.checked,
            claim.occurrence(),
            packed_index,
        ) {
            Ok(occurrence) => occurrence,
            Err(_) => {
                return GenerateExecution {
                    settlement: GenerateSettlement::unsupported(selected_unsupported_diagnostic(
                        request_index,
                        item,
                        claim,
                        backend,
                        "the selected checked occurrence cannot be represented for Kani",
                    )),
                    artifacts: Vec::new(),
                };
            }
        };
        let typed_rule = {
            let mut context =
                cg::GenerationContext::new(&mut prepared.generation_budget, &prepared.cancel);
            let precondition = match (claim.contract(), claim.entry_values()) {
                (Some(contract), Some(values)) => super::checked_rule::generate_precondition(
                    &mut context,
                    cg::SelectedCheckedRule {
                        package: &prepared.checked,
                        occurrence: &selected_occurrence,
                        name: &item.claim,
                        kind: cg::CheckedRuleKind::Condition,
                    },
                    request_item,
                    contract,
                    values,
                    ceilings,
                    u32::from(kani.unwind).into(),
                ),
                _ => Ok(None),
            };
            match precondition {
                Ok(None) => super::checked_rule::generate_checked_rule_selection(
                    &mut context,
                    &prepared.checked,
                    request_item,
                    &item.claim,
                    &selected_occurrence,
                    ceilings,
                    u32::from(kani.unwind).into(),
                ),
                result => result,
            }
        };
        match typed_rule {
            Ok(Some(outcome)) => {
                return checked_rule_execution(request_index, item, backend, claim, &outcome);
            }
            Err(error) => {
                return generation_error_execution(
                    request_index,
                    item,
                    claim.occurrence(),
                    cg::RoutedGenerationError::Kani(error),
                );
            }
            Ok(None) => {}
        }
        let routed = match cg::RoutedGenerationItem::from_descriptor(
            packed_index,
            node_id,
            Candidate::new(BackendId::new(backend)),
            descriptor,
        ) {
            Ok(routed) => routed,
            Err(_) => {
                return internal_generate_execution(
                    GenerateInvariant::AdmittedBackendRouteRejectedByCodegen,
                );
            }
        }
        .with_scalar_selection(
            &lowered.contract_package,
            lowered.result_selections[packed_index].clone(),
        );
        let routed = match lowered.requirements.get(packed_index).cloned().flatten() {
            Some(requirement) => routed.with_requirement(requirement),
            None => {
                return internal_generate_execution(
                    GenerateInvariant::SelectedValueValidityMissingProjection,
                );
            }
        };
        let contexts = cg::GenerationContexts {
            kani: Some(cg::KaniGenerationContext {
                ceilings,
                unwind: u32::from(kani.unwind).into(),
                requirement_records: &lowered.records,
            }),
        };
        let mut context =
            cg::GenerationContext::new(&mut prepared.generation_budget, &prepared.cancel);
        let generation = match cg::generate_routed(
            &mut context,
            &prepared.checked,
            &lowered.contract_package,
            &lowered.positions,
            &[routed],
            &contexts,
        ) {
            Ok(generation) => generation,
            Err(error) => {
                return generation_error_execution(request_index, item, claim.occurrence(), error);
            }
        };
        let Some(output) = generation.items.first() else {
            return internal_generate_execution(GenerateInvariant::SingletonOutputOmitted);
        };
        match &output.output {
            cg::KindOutput::Kani {
                record,
                harness: Some(harness),
            } => {
                let mut artifacts = Vec::new();
                let mut add_artifact = |kind: &str, path: &str, bytes: Vec<u8>| {
                    let source_map = vec![GenerateSourceMapEntry::whole_artifact(
                        claim.occurrence(),
                        bytes.len(),
                    )];
                    artifacts.push(GenerateArtifact {
                        kind: kind.to_owned(),
                        identity: path.to_owned(),
                        bytes,
                        source_map,
                    });
                };
                add_artifact(
                    "proof-harness",
                    &harness.rust.path,
                    harness.rust.contents.as_bytes().to_vec(),
                );
                add_artifact(
                    "proof-harness-record",
                    &harness.record.path,
                    harness.record.contents.as_bytes().to_vec(),
                );
                for artifact in generation.oracle_artifacts.unwrap_or_default() {
                    add_artifact(
                        "oracle",
                        &artifact.path,
                        artifact.contents.as_bytes().to_vec(),
                    );
                }
                match serde_json::to_vec(record.as_ref()) {
                    Ok(bytes) => add_artifact("obligation-record", "obligation-record.json", bytes),
                    Err(_) => {
                        return internal_generate_execution(
                            GenerateInvariant::ObligationRecordEncodingFailed,
                        );
                    }
                }
                GenerateExecution {
                    settlement: GenerateSettlement::generated(backend),
                    artifacts,
                }
            }
            cg::KindOutput::Kani {
                record,
                harness: None,
            } => {
                let _ = record;
                GenerateExecution {
                    settlement: GenerateSettlement::unsupported(selected_unsupported_diagnostic(
                        request_index,
                        item,
                        claim,
                        backend,
                        "CG did not emit a harness for the selected item",
                    )),
                    artifacts: Vec::new(),
                }
            }
            cg::KindOutput::Process => GenerateExecution {
                settlement: GenerateSettlement::unsupported(selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    backend,
                    "the selected backend has no generator arm for this target",
                )),
                artifacts: Vec::new(),
            },
            cg::KindOutput::PackageRefused => {
                internal_generate_execution(GenerateInvariant::PackageRefusalAfterSelectedBackend)
            }
        }
    }
}

fn checked_rule_execution(
    request_index: usize,
    item: &GenerateRequestItem,
    backend: &str,
    claim: &GenerateClaimContext,
    outcome: &cg::KaniObligationOutcome,
) -> GenerateExecution {
    let record = match outcome.records().first() {
        Some(record) => record,
        None => {
            return internal_generate_execution(GenerateInvariant::SingletonOutputOmitted);
        }
    };
    let Some(
        cg::CheckedRuleHarness::ValueClause(harness) | cg::CheckedRuleHarness::Condition(harness),
    ) = outcome.checked_rule_harness(0)
    else {
        return checked_rule_refusal_execution(request_index, item, backend, claim, record);
    };
    let mut artifacts = Vec::new();
    let mut add_artifact = |kind: &str, path: &str, bytes: Vec<u8>| {
        let source_map = vec![GenerateSourceMapEntry::whole_artifact(
            claim.occurrence(),
            bytes.len(),
        )];
        artifacts.push(GenerateArtifact {
            kind: kind.to_owned(),
            identity: path.to_owned(),
            bytes,
            source_map,
        });
    };
    add_artifact(
        "proof-harness",
        &harness.rust.path,
        harness.rust.contents.as_bytes().to_vec(),
    );
    add_artifact(
        "proof-harness-record",
        &harness.record.path,
        harness.record.contents.as_bytes().to_vec(),
    );
    match serde_json::to_vec(record) {
        Ok(bytes) => add_artifact("obligation-record", "obligation-record.json", bytes),
        Err(_) => {
            return internal_generate_execution(GenerateInvariant::ObligationRecordEncodingFailed);
        }
    }
    GenerateExecution {
        settlement: GenerateSettlement::generated(backend),
        artifacts,
    }
}

/// Keep Codegen's typed refusal attached to an operation-contract item. A
/// missing harness is an unsupported result only when Codegen records why it
/// could not prepare one; a record that claims support without a harness is an
/// internal inconsistency.
fn checked_rule_refusal_execution(
    request_index: usize,
    item: &GenerateRequestItem,
    backend: &str,
    claim: &GenerateClaimContext,
    record: &cg::ObligationRecord,
) -> GenerateExecution {
    let Some((terminal, cause)) = checked_rule_refusal_cause(&record.disposition) else {
        return internal_generate_execution(
            GenerateInvariant::SelectedGenerateItemMissingLoweredRequirement,
        );
    };
    let mut diagnostic = selected_unsupported_diagnostic(
        request_index,
        item,
        claim,
        backend,
        "Codegen refused the selected checked rule",
    );
    let mut details = diagnostic.details().cloned().unwrap_or_default();
    details.insert("codegen_cause".to_owned(), cause);
    diagnostic = diagnostic.with_details(Some(details));
    GenerateExecution {
        settlement: GenerateSettlement::from_diagnostic(terminal, diagnostic),
        artifacts: Vec::new(),
    }
}

fn checked_rule_refusal_cause(
    disposition: &cg::ObligationDisposition,
) -> Option<(GenerateTerminal, Value)> {
    Some(match disposition {
        cg::ObligationDisposition::Unsupported { reason } => (
            GenerateTerminal::Unsupported,
            serde_json::json!({ "kind": "unsupported", "reason": reason }),
        ),
        cg::ObligationDisposition::RequiresBound { unbounded_type } => (
            GenerateTerminal::Unsupported,
            serde_json::json!({ "kind": "requires_bound", "unbounded_type": unbounded_type }),
        ),
        cg::ObligationDisposition::InvalidRequest { reason } => (
            GenerateTerminal::InvalidRequest,
            serde_json::json!({ "kind": "invalid_request", "reason": reason }),
        ),
        cg::ObligationDisposition::Supported { .. }
        | cg::ObligationDisposition::SupportedInvariant { .. } => {
            return None;
        }
    })
}

#[cfg(test)]
mod checked_rule_refusal_tests {
    use std::sync::Arc;

    use filament_contract_model::{CheckedNodeId, CheckedNodePathSegment, CheckedOccurrenceRole};
    use fsl_command::command::GenerateTerminal;
    use ix_trace_rs::trace;
    use serde_json::json;

    use super::checked_rule_refusal_cause;
    use filament_contract_codegen as cg;

    #[test]
    #[trace("FSpec-FR-834-AC-6")]
    fn operation_rule_unsupported_keeps_codegen_reason() {
        let reason = cg::UnsupportedObligation::CheckedRule {
            kind: cg::CheckedRuleKind::Condition,
            name: "withdraws".to_owned(),
            occurrence: Box::new(cg::RequirementOccurrence {
                node_id: CheckedNodeId {
                    package: Arc::from("pkg"),
                    path: vec![CheckedNodePathSegment::Name(Arc::from("withdraws"))],
                    ordinal: 0,
                },
                role: CheckedOccurrenceRole::Claim,
                ordinal: 0,
            }),
        };
        let disposition = cg::ObligationDisposition::Unsupported { reason };
        let expected_reason = match &disposition {
            cg::ObligationDisposition::Unsupported { reason } => {
                serde_json::to_value(reason).expect("Codegen refusal serializes")
            }
            _ => unreachable!("the fixture is an unsupported disposition"),
        };
        let (terminal, cause) = checked_rule_refusal_cause(&disposition)
            .expect("an unsupported Codegen disposition has a typed cause");

        assert_eq!(terminal, GenerateTerminal::Unsupported);
        assert_eq!(
            cause,
            json!({"kind": "unsupported", "reason": expected_reason})
        );
    }
}

fn generation_error_execution(
    request_index: usize,
    item: &GenerateRequestItem,
    occurrence: &OccurrenceKey,
    error: cg::RoutedGenerationError,
) -> GenerateExecution {
    match &error {
        cg::RoutedGenerationError::BackendKindDisagrees { .. }
        | cg::RoutedGenerationError::ExcludedDriverIndex { .. }
        | cg::RoutedGenerationError::DuplicateRequestIndex { .. }
        | cg::RoutedGenerationError::DuplicateHarness { .. }
        | cg::RoutedGenerationError::KaniRecordCountMismatch { .. }
        | cg::RoutedGenerationError::KaniDuplicatePositionOutOfRange { .. }
        | cg::RoutedGenerationError::UnauthenticatedOperationView { .. }
        | cg::RoutedGenerationError::RequirementRecord { .. }
        | cg::RoutedGenerationError::Package(cg::PackageRequestError::ExcludedDriverIndex {
            ..
        })
        | cg::RoutedGenerationError::Kani(
            cg::KaniObligationError::EmptyRequest | cg::KaniObligationError::TractabilityTable(_),
        ) => internal_generate_execution(
            GenerateInvariant::SingletonGenerationRejectedAfterPreflight,
        ),
        cg::RoutedGenerationError::ScalarSelectionMismatch { .. }
        | cg::RoutedGenerationError::Package(
            cg::PackageRequestError::SourceMismatch { .. }
            | cg::PackageRequestError::ItemPositions { .. }
            | cg::PackageRequestError::Count { .. }
            | cg::PackageRequestError::Identity { .. }
            | cg::PackageRequestError::AccountingIdentity { .. }
            | cg::PackageRequestError::Position { .. }
            | cg::PackageRequestError::OrphanContextRoot { .. }
            | cg::PackageRequestError::ReachedClosure { .. },
        )
        | cg::RoutedGenerationError::ContractScalar(_)
        | cg::RoutedGenerationError::MissingKindContext { .. }
        | cg::RoutedGenerationError::Kani(
            cg::KaniObligationError::Stopped(_)
            | cg::KaniObligationError::CheckedSelectionAllocation { .. }
            | cg::KaniObligationError::TooManyItems { .. }
            | cg::KaniObligationError::InvalidUnwind { .. },
        ) => caller_generation_refusal(
            request_index,
            item,
            occurrence,
            DriverRefusal::Generation(error),
        ),
    }
}

fn caller_generation_refusal(
    request_index: usize,
    item: &GenerateRequestItem,
    occurrence: &OccurrenceKey,
    refusal: DriverRefusal,
) -> GenerateExecution {
    let terminal = match refusal.kind() {
        crate::OutcomeKind::Limit | crate::OutcomeKind::Cancelled => GenerateTerminal::Incomplete,
        crate::OutcomeKind::Fault => GenerateTerminal::InternalFailure,
        crate::OutcomeKind::Refused => GenerateTerminal::Refusal,
    };
    let cause = match refusal.kind() {
        crate::OutcomeKind::Cancelled => Some("cancelled"),
        crate::OutcomeKind::Limit => Some("resource-limit-exceeded"),
        crate::OutcomeKind::Fault | crate::OutcomeKind::Refused => None,
    };
    let diagnostic = OutcomeDiagnostic::new(
        cause,
        refusal.code(),
        None,
        format!("Codegen stopped while generating the selected claim: {refusal}"),
    )
    .with_details(Some(serde_json::Map::from_iter([
        ("request_index".to_owned(), serde_json::json!(request_index)),
        ("claim".to_owned(), serde_json::json!(item.claim)),
        ("target".to_owned(), serde_json::json!(item.target.as_str())),
        (
            "occurrence".to_owned(),
            serde_json::json!(occurrence.to_string()),
        ),
        (
            "typed_stop".to_owned(),
            serde_json::json!(format!("{refusal:?}")),
        ),
    ])));
    GenerateExecution {
        settlement: GenerateSettlement::from_diagnostic(terminal, diagnostic),
        artifacts: Vec::new(),
    }
}

struct SourceRuleContext<'a> {
    package: &'a CheckedPackageV2,
    rows: &'a GeneratePackageRequirementRows<'a>,
    emission: &'a fsl_package_base::Emission,
    requirements: &'a RequirementMap,
    subject: &'a fsl_analyze::analyze::document::SubjectSelection,
    budget: &'a mut NativeJoinBudget,
}

#[implements("FSpec-FR-834-AC-1")]
#[implements("FSpec-FR-834-AC-6")]
fn select_source_generate_items(
    registry: &AdmittedRegistry,
    source: SourceRuleContext<'_>,
    requested: &[GenerateRequestItem],
    cancel: &Cancel,
    selected_items: &mut [Option<RequirementItem>],
    selections: &mut Vec<GenerateSelection>,
) -> Result<(), GenerateSettlement> {
    use fsl_package_read::{bare::IdentityFileRefusal, source_read};

    let mut supplies = None;
    for (request_index, item) in requested.iter().enumerate() {
        if cancel.poll() {
            return Err(incomplete_settlement(
                cancel
                    .cause()
                    .unwrap_or(filament_exact::CancelCause::Requested),
            ));
        }
        let kind = match fsl_semantics_check::check::capability_from_wire(&item.kind) {
            Ok(kind) => kind,
            Err(_) => {
                selected_items[request_index] = None;
                selections.push(GenerateSelection::Settled(invalid_kind_settlement(
                    request_index,
                    item,
                )));
                continue;
            }
        };
        let named = match item.backend.as_deref() {
            Some(name) => match BackendId::from_wire(name) {
                Ok(backend) => Some(backend),
                Err(_) => {
                    selected_items[request_index] = None;
                    selections.push(GenerateSelection::Settled(invalid_backend_settlement(
                        request_index,
                        item,
                    )));
                    continue;
                }
            },
            None => None,
        };
        if let Ok(ClaimRoute::FunctionClause(claim)) = source.rows.claim_route(&item.claim, kind) {
            let supply = supplies.get_or_insert_with(|| {
                let identities =
                    source_read::identity_rows(source.emission, source.package, source.budget)?;
                let equality =
                    source_read::equality_witness(source.emission, source.package, source.budget)?;
                Ok::<_, IdentityFileRefusal>((identities, equality))
            });
            if let Some(cause) = cancel.cause() {
                return Err(incomplete_settlement(cause));
            }
            let route = match supply {
                Ok((identities, equality)) => GeneratePackageRequirementRows::with_supply(
                    source.package,
                    identities,
                    Some(equality),
                )
                .function_clause_context(
                    &claim,
                    request_index,
                    source.subject,
                    source.budget,
                ),
                Err(error) => {
                    let native_join = match error {
                        IdentityFileRefusal::Native(native) => Some((**native).clone().into()),
                        IdentityFileRefusal::Rows(rows) => {
                            Some(fsl_package_base::NativeJoinFailure::from(*rows))
                        }
                        _ => None,
                    };
                    Err(GeneratePackageItemError::FunctionClauseUnread {
                        function: item.claim.clone(),
                        reason: error.to_string(),
                        native_join: native_join
                            .map(|failure| Box::new(failure.with_budget(source.budget))),
                    })
                }
            };
            let settlement = match route {
                Ok((requirements, evidence, parts)) => {
                    let candidates =
                        route_candidates(&requirements, evidence, registry, named.as_ref());
                    selected_items[request_index] =
                        Some(RequirementItem::from_parts(parts, candidates));
                    GenerateSettlement::unsupported(generic_unsupported_diagnostic(
                        request_index,
                        item,
                        None,
                        "selected backend generation adapter is not available for this target",
                    ))
                }
                Err(error) => error.settlement_for_item(request_index, item, None),
            };
            selections.push(GenerateSelection::Settled(settlement));
            continue;
        }
        let claim = match source.rows.claim_context(&item.claim) {
            Ok(claim) => claim,
            Err(error) => {
                selected_items[request_index] = None;
                selections.push(GenerateSelection::Settled(error.settlement_for_item(
                    request_index,
                    item,
                    None,
                )));
                continue;
            }
        };
        let all_for_name = items_from_requirements(source.requirements, registry, named.as_ref());
        let matches = all_for_name
            .into_iter()
            .filter(|candidate| {
                candidate.occurrence() == claim.occurrence() && candidate.kind() == kind
            })
            .collect::<Vec<_>>();
        let [matched] = matches.as_slice() else {
            selected_items[request_index] = None;
            selections.push(GenerateSelection::Settled(
                GeneratePackageItemError::ClaimKindUnresolved {
                    claim: item.claim.clone(),
                    kind: item.kind.clone(),
                }
                .settlement_for_item(request_index, item, Some(&claim)),
            ));
            continue;
        };
        selected_items[request_index] = Some(RequirementItem::from_parts(
            {
                let mut parts = matched.parts();
                parts.index = fsl_foundation::RequestIndex::new(request_index);
                parts
            },
            matched.candidates().clone(),
        ));
        selections.push(GenerateSelection::Settled(GenerateSettlement::unsupported(
            generic_unsupported_diagnostic(
                request_index,
                item,
                Some(&claim),
                "selected backend generation adapter is not available for this target",
            ),
        )));
    }
    Ok(())
}

impl GenerateDriver<'_> {
    #[implements("FSpec-FR-834-AC-1")]
    #[implements("FSpec-FR-834-AC-6")]
    fn prepare_package_items(
        &self,
        package: &mut fsl_command::command::GeneratePackageInputs,
        requested: &[GenerateRequestItem],
        cancel: &Cancel,
    ) -> Result<PreparedPackageItems, GenerateSettlement> {
        let checked = Arc::new(package.package().clone());
        let mut items = Vec::with_capacity(requested.len());
        let mut selections = Vec::with_capacity(requested.len());
        let subject = package.subject().clone();
        let hybrid_work_limit = package.limits().read.work;
        for (index, item) in requested.iter().enumerate() {
            if cancel.poll() {
                return Err(incomplete_settlement(
                    cancel
                        .cause()
                        .unwrap_or(filament_exact::CancelCause::Requested),
                ));
            }
            let rows = package.requirement_rows();
            let claim_result = rows.claim_context(&item.claim);
            let kind = match fsl_semantics_check::check::capability_from_wire(&item.kind) {
                Ok(kind) => kind,
                Err(_) => {
                    items.push(None);
                    selections.push(GenerateSelection::Settled(match &claim_result {
                        Err(error) => error.settlement_for_item(index, item, None),
                        Ok(_) => invalid_kind_settlement(index, item),
                    }));
                    continue;
                }
            };
            let claim = claim_result.ok();
            let route = rows.claim_route(&item.claim, kind);
            if let (Err(error), None) = (&route, &claim) {
                items.push(None);
                selections.push(GenerateSelection::Settled(
                    error.settlement_for_item(index, item, None),
                ));
                continue;
            }
            let named = match item.backend.as_deref() {
                Some(name) => match BackendId::from_wire(name) {
                    Ok(backend) => Some(backend),
                    Err(_) => {
                        items.push(None);
                        selections.push(GenerateSelection::Settled(invalid_backend_settlement(
                            index, item,
                        )));
                        continue;
                    }
                },
                None => None,
            };
            let Ok(route) = route else {
                items.push(None);
                selections.push(GenerateSelection::Settled(
                    GeneratePackageItemError::ClaimKindUnresolved {
                        claim: item.claim.clone(),
                        kind: item.kind.clone(),
                    }
                    .settlement_for_item(index, item, claim.as_ref()),
                ));
                continue;
            };
            let (requirements, evidence, mut parts) =
                match package.route_context_for(&route, index, &subject, hybrid_work_limit) {
                    Ok(context) => context,
                    Err(error) => {
                        items.push(None);
                        selections.push(GenerateSelection::Settled(error.settlement_for_item(
                            index,
                            item,
                            claim.as_ref(),
                        )));
                        continue;
                    }
                };
            parts.index = fsl_foundation::RequestIndex::new(index);
            let candidates =
                route_candidates(&requirements, evidence, self.registry, named.as_ref());
            items.push(Some(RequirementItem::from_parts(parts, candidates)));
            selections.push(GenerateSelection::Settled(GenerateSettlement::unsupported(
                generic_unsupported_diagnostic(
                    index,
                    item,
                    claim.as_ref(),
                    "selected backend generation adapter is not available for this target",
                ),
            )));
        }
        Ok(PreparedPackageItems {
            checked,
            items,
            selections,
        })
    }

    #[implements("FSpec-FR-834-AC-1")]
    fn prepare_source(
        &self,
        source: &mut GenerateSourceInputs,
        cancel: &Cancel,
    ) -> Result<
        (
            Arc<CheckedPackageV2>,
            RequirementMap,
            fsl_replay_spine::spine::EmittedUnit,
        ),
        GenerateSettlement,
    > {
        let parsed = match source.take_parsed_program() {
            Some(Ok(parsed)) => parsed,
            Some(Err(failure)) => return Err(front_end_failure_settlement(failure)),
            None => {
                return Err(internal_generate_settlement(
                    GenerateInvariant::ParsedProgramNotRetained,
                ));
            }
        };
        if cancel.poll() {
            return Err(incomplete_settlement(
                cancel
                    .cause()
                    .unwrap_or(filament_exact::CancelCause::Requested),
            ));
        }
        let models = fsl_replay_spine::spine::select(
            &parsed,
            source.model_packages(),
            source.spine_limits().model,
            cancel,
        )
        .map_err(front_end_failure_settlement)?
        .into_value();
        let temporal_selections = source
            .clocks()
            .map(|clocks| fsl_replay_engine::spine::request_check_selections(clocks, &parsed))
            .unwrap_or_default();
        let mut check_options = fsl_replay_spine::spine::UnitCheckOptions::new(
            source.package_name().to_owned(),
            &models,
            source.dependency_input(),
            *source.spine_limits(),
            cancel,
        );
        check_options.refinement_internals = source.refinement_internals();
        check_options.temporal_selections = &temporal_selections;
        check_options.clocks = source.clocks();
        check_options.check_mode = Some(source.check_mode());
        check_options.integer_division = source.integer_division().copied();
        let checked = fsl_replay_engine::spine::check_with_profile_catalog(
            &parsed,
            fsl_replay_spine::spine::ProfileCatalogInput {
                catalog: source.extension_catalog(),
                limits: *source.profile_limits(),
            },
            check_options,
        )
        .map_err(|failure| {
            GenerateSettlement::from_profile_check_failure(failure).unwrap_or_else(|_| {
                internal_generate_settlement(
                    GenerateInvariant::ProfileCheckFailureCouldNotBeWritten,
                )
            })
        })?
        .into_value();
        let package_selections = match source.clocks() {
            Some(clocks) => {
                fsl_replay_engine::spine::request_package_selections(clocks, &checked, &[&parsed])
                    .map_err(|refusal| compile_refusal_settlement(&refusal))?
            }
            None => Vec::new(),
        };
        let emitted = fsl_replay_engine::spine::package_with_temporal_selections(
            &checked,
            &package_selections,
            source.spine_limits().package,
            cancel,
        )
        .map_err(front_end_failure_settlement)?
        .into_value();
        let strict = handoff(
            &FslCg,
            &models,
            &checked,
            &emitted,
            source.spine_limits().imports,
            source.spine_limits().package.emit(),
        )
        .map_err(driver_refusal_settlement)?;
        let requirements = checked.package().checker_record().requirements().clone();
        Ok((Arc::new(strict), requirements, emitted))
    }
}

fn invalid_kind_settlement(index: usize, item: &GenerateRequestItem) -> GenerateSettlement {
    let diagnostic = fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic::new(
        Some("unknown-capability"),
        "invalid_capability",
        None,
        "the requested capability kind is not one the code generator knows",
    )
    .with_details(Some(serde_json::Map::from_iter([
        ("request_index".to_owned(), serde_json::json!(index)),
        ("kind".to_owned(), serde_json::json!(item.kind)),
        ("claim".to_owned(), serde_json::json!(item.claim)),
        ("target".to_owned(), serde_json::json!(item.target.as_str())),
    ])));
    GenerateSettlement::from_diagnostic(GenerateTerminal::InvalidRequest, diagnostic)
}

/// The settlement of an item the code generator's contract model did not
/// lower, so no backend was negotiated for it.
///
/// A claim the model cannot represent (an unsupported construct, or a type
/// with no bound) is a claim the generator cannot emit: it settles
/// `unsupported` like any other. A limit the model's lowering of this item
/// reached settles it `incomplete`, as the same limit does for a whole
/// lowering. The model's other records stay internal failures.
///
/// `occurrence` is the claim's source occurrence, named in the details.
#[implements("FSpec-FR-834-AC-6")]
#[implements("FR-002-AC-37")]
fn contract_model_refusal_settlement(
    index: usize,
    item: &GenerateRequestItem,
    occurrence: Option<&OccurrenceKey>,
    record: &filament_contract_model::ContractFeatureRecordV1,
) -> Result<GenerateSettlement, GenerateInvariant> {
    use filament_contract_model::ContractFeatureRecordV1 as Record;
    let (name, target) = (&item.claim, item.target.as_str());
    let message = match record {
        Record::Unsupported { .. } => format!(
            "the code generator could not lower claim `{name}` for target `{target}` into its contract model, so no backend was chosen"
        ),
        Record::RequiresBound { .. } => format!(
            "the code generator could not lower claim `{name}` for target `{target}` into its contract model because one of its types has no bound, so no backend was chosen"
        ),
        Record::Failed {
            limit_kind,
            limit,
            consumed,
            ..
        } => {
            let limit_kind = serde_json::to_value(limit_kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            let mut detail = item_detail(index, item, occurrence);
            detail.insert("limit_kind".to_owned(), serde_json::json!(limit_kind));
            detail.insert("limit".to_owned(), serde_json::json!(limit));
            detail.insert("consumed".to_owned(), serde_json::json!(consumed));
            return Ok(GenerateSettlement::from_diagnostic(
                GenerateTerminal::Incomplete,
                OutcomeDiagnostic::new(
                    None,
                    fsl_foundation::Code::ResourceExhausted.as_str(),
                    None,
                    format!(
                        "the code generator stopped lowering claim `{name}` for target `{target}` at its {limit_kind} limit ({consumed} over {limit}), so no backend was chosen"
                    ),
                )
                .with_details(Some(detail)),
            ));
        }
        Record::Lowered { .. }
        | Record::InvalidInput { .. }
        | Record::InvalidBody { .. }
        | Record::BodyIncomplete { .. } => {
            return Err(GenerateInvariant::StrictPackageRefusalBeforeNegotiation {
                claim: name.clone(),
                target: target.to_owned(),
            });
        }
    };
    Ok(GenerateSettlement::unsupported(unsupported_diagnostic_at(
        index, item, occurrence, &message,
    )))
}

fn route_candidates(
    requirements: &fsl_semantics_check::family::Requirements,
    evidence: Option<EvidenceKind>,
    registry: &Registry,
    named: Option<&BackendId>,
) -> CandidateOutcome {
    let outcome = match evidence {
        Some(evidence) => registry.candidates_for_evidence(
            requirements.kind(),
            &fsl_route::ItemEvidence::Kind(evidence),
            named,
        ),
        None if requirements.kind() == Capability::ProbabilisticSatisfaction => {
            CandidateOutcome::Candidates(CandidateSet::none(requirements.kind(), named))
        }
        None => registry.candidates_for_temporal_dynamics(
            requirements.kind(),
            named,
            requirements.fairness(),
            &Default::default(),
            requirements.hybrid_dynamics(),
        ),
    };
    let refinement = matches!(
        requirements.property_form(),
        Some(filament_semantic_value::fairness::PropertyForm::Refinement { .. })
    );
    let outcome = if refinement && !requirements.timed() {
        registry.restrict_to_untimed_refinement(outcome)
    } else {
        registry.restrict_to_timed(outcome, requirements.timed())
    };
    let outcome = if requirements.kind() == Capability::Schedulability {
        registry.restrict_to_task_product(outcome, requirements.task_product())
    } else {
        outcome
    };
    let outcome = match outcome {
        CandidateOutcome::Candidates(_) if requirements.unsupported().is_some() => {
            CandidateOutcome::Candidates(CandidateSet::none(requirements.kind(), named))
        }
        other => other,
    };
    fsl_route::tie::exclude_en1(
        outcome,
        requirements.kind(),
        named,
        requirements.invariant_clause(),
    )
}

#[implements("FSpec-FR-834-AC-1")]
fn registry_entries(
    registry: &AdmittedRegistry,
) -> Result<Vec<GenerateRegistryEntry>, GenerateSettlement> {
    let mut entries = Vec::new();
    for descriptor in registry.descriptors() {
        let identity = descriptor.id().as_str();
        let Some(manifest) = registry
            .manifests()
            .iter()
            .find(|manifest| manifest.identity == identity)
        else {
            return Err(internal_generate_settlement(
                GenerateInvariant::RegisteredBackendMissingManifest,
            ));
        };
        let Some(wire) = manifest.wire.as_deref() else {
            return Err(internal_generate_settlement(
                GenerateInvariant::RegisteredBackendMissingToolRecord,
            ));
        };
        let value: Value = serde_json::from_slice(wire).map_err(|_| {
            internal_generate_settlement(GenerateInvariant::RegisteredToolRecordInvalidJson)
        })?;
        let Some(tool) = value.get("tool") else {
            return Err(internal_generate_settlement(
                GenerateInvariant::RegisteredBackendMissingToolRecord,
            ));
        };
        let entry = GenerateRegistryEntry::read(&serde_json::json!({
            "backend": identity,
            "tool": tool,
        }))
        .map_err(|_| {
            internal_generate_settlement(GenerateInvariant::RegisteredToolRecordInvalid)
        })?;
        entries.push(entry);
    }
    entries.sort_by(|left, right| left.backend.cmp(&right.backend));
    Ok(entries)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod generate_registry_tests {
    use std::sync::Arc;

    use super::{registry_entries, GenerateRegistryEntry};
    use crate::{build_registry, ProviderManifest};

    /// The registry retains the admitted Kani manifest's tool object on its
    /// wire entry. No acceptance criterion is asserted here.
    #[test]
    fn registry_wire_carries_the_admitted_kani_tool_object() {
        let manifest = ProviderManifest {
            identity: "kani".to_owned(),
            advertises: vec![(
                Some("value-validity".to_owned()),
                Some("bounded".to_owned()),
            )],
            domains: Some(vec!["integer".to_owned()]),
            bounds: None,
            fairness_kinds: None,
            wire: Some(Arc::<[u8]>::from(
                serde_json::to_vec(&serde_json::json!({
                    "backend": "kani",
                    "advertises": [{
                        "kind": "value-validity",
                        "mode": "bounded"
                    }],
                    "domains": ["integer"],
                    "tool": {
                        "name": "filament-driver",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }))
                .expect("the fixture manifest has a fixed JSON shape"),
            )),
        };
        let registry = build_registry(&[manifest]).expect("the linked Kani manifest admits");
        let wire = serde_json::to_value(
            registry_entries(&registry)
                .expect("tool is retained")
                .iter()
                .map(GenerateRegistryEntry::wire)
                .collect::<Vec<_>>(),
        )
        .expect("the registry entries serialize");

        assert_eq!(
            wire,
            serde_json::json!([{
                "backend": "kani",
                "tool": {
                    "name": "filament-driver",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }])
        );
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed fixture or settlement is the test failure report"
)]
mod contract_model_refusal_tests {
    use std::sync::Arc;

    use filament_contract_model::{
        CheckedNodeId, CheckedNodePathSegment, CheckedPackageLimit, ContractFeatureRecordV1,
    };
    use filament_exact::{NodeKey, Origin, PathSegment, Role};
    use filament_semantic_value::provenance::OccurrenceKey;
    use fsl_command::command::{
        GenerateItemResult, GenerateRequestItem, GenerateSettlement, GenerateTarget,
        GenerateTerminal,
    };
    use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
    use fsl_replay_base::outcome::OutcomeLocus;
    use ix_trace_rs::trace;
    use serde_json::json;

    use super::contract_model_refusal_settlement;

    /// A function-name claim: a `value-validity` item for target `aot-crate`.
    fn item() -> GenerateRequestItem {
        GenerateRequestItem {
            claim: "Small".to_owned(),
            kind: "value-validity".to_owned(),
            backend: None,
            target: GenerateTarget::AotCrate,
            required: true,
            kani: None,
        }
    }

    fn node() -> CheckedNodeId {
        CheckedNodeId {
            package: Arc::from("pkg"),
            path: vec![CheckedNodePathSegment::Name(Arc::from("Small"))],
            ordinal: 0,
        }
    }

    /// The packed item's occurrence, which a function-name claim's locus is.
    fn occurrence() -> OccurrenceKey {
        OccurrenceKey::new(
            NodeKey::new(
                "pkg".to_owned(),
                vec![PathSegment::Text("Small".to_owned())],
                0,
            )
            .expect("a fixture key is admissible"),
            Origin::new(Role::new("declaration"), 0),
        )
    }

    fn details(claim_occurrence: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::from_iter([
            ("request_index".to_owned(), json!(3)),
            ("claim".to_owned(), json!("Small")),
            ("kind".to_owned(), json!("value-validity")),
            ("target".to_owned(), json!("aot-crate")),
            ("backend".to_owned(), serde_json::Value::Null),
            ("claim_occurrence".to_owned(), claim_occurrence),
        ])
    }

    fn occurrence_json() -> serde_json::Value {
        json!({"node": occurrence().node().to_string(), "role": "declaration", "ordinal": 0})
    }

    /// An item the contract model cannot represent settles `unsupported`,
    /// and its details name the claim's source occurrence even when the
    /// claim is a function name with no claim-table row.
    #[trace("FSpec-FR-834-AC-6")]
    #[test]
    fn unsupported_record_names_the_packed_occurrence() {
        let record = ContractFeatureRecordV1::Unsupported {
            node_id: node(),
            unsupported_node_id: node(),
            node_tag: "hybrid".into(),
        };
        let settlement =
            contract_model_refusal_settlement(3, &item(), Some(&occurrence()), &record)
                .unwrap_or_else(|_| panic!("an unsupported record settles"));
        let expected = GenerateSettlement::unsupported(
            OutcomeDiagnostic::new(
                Some("unsupported-requested-capability"),
                "unsupported_projection",
                Some(OutcomeLocus::Occurrence {
                    occurrence: occurrence().to_string(),
                }),
                "the code generator could not lower claim `Small` for target `aot-crate` \
                 into its contract model, so no backend was chosen",
            )
            .with_details(Some(details(occurrence_json()))),
        );
        assert_eq!(settlement, expected);
    }

    /// A limit the contract model's lowering of one item reached settles that
    /// item `incomplete` with `resource_exhausted`, naming the limit kind, the
    /// limit and the consumed count; it is not an internal failure. No
    /// criterion owns a per-item lowering limit in generate, so this test
    /// carries no trace tag. CG's lowering work limit is fixed at 65,536, so
    /// no CLI request can reach it practically; this is the unit case.
    #[test]
    fn failed_record_settles_incomplete_naming_the_limit() {
        let record = ContractFeatureRecordV1::Failed {
            node_id: node(),
            limit_kind: CheckedPackageLimit::Work,
            limit: "65536".into(),
            consumed: "65537".into(),
        };
        let settlement =
            contract_model_refusal_settlement(3, &item(), Some(&occurrence()), &record)
                .unwrap_or_else(|_| panic!("a failed record settles"));
        assert_eq!(settlement.result(), GenerateItemResult::Incomplete);
        let mut detail = details(occurrence_json());
        detail.insert("limit_kind".to_owned(), json!("work"));
        detail.insert("limit".to_owned(), json!("65536"));
        detail.insert("consumed".to_owned(), json!("65537"));
        let expected = GenerateSettlement::from_diagnostic(
            GenerateTerminal::Incomplete,
            OutcomeDiagnostic::new(
                None,
                "resource_exhausted",
                None,
                "the code generator stopped lowering claim `Small` for target `aot-crate` \
                 at its work limit (65537 over 65536), so no backend was chosen",
            )
            .with_details(Some(detail)),
        );
        assert_eq!(settlement, expected);
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed generation boundary assertion is the test report"
)]
mod generation_error_tests {
    use std::num::NonZeroU64;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use filament_contract_model::NativeJoinBudget;
    use filament_exact::{Cancel, CancelCause};
    use fsl_command::command::{
        GenerateItemResult, GenerateKaniContext, GenerateRequestItem, GenerateTarget,
    };
    use fsl_foundation::BackendId;
    use fsl_foundation::SourceIdentity;
    use fsl_replay_base::limits::spine_limits::SpineLimits;

    use super::*;
    use crate::{build_registry, ProviderManifest};

    struct Fixture {
        checked: Arc<CheckedPackageV2>,
        items: Vec<RequirementItem>,
        lowered: LoweredDriverRequest,
        descriptor: cg::NegotiationDescriptor,
        candidate: Candidate,
        request: GenerateRequestItem,
        occurrence: OccurrenceKey,
    }

    fn fixture() -> Fixture {
        let source = "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"filament.value.complete/v1\";\n\
             function inc using v(x: Int[0, 9]): Int[0, 10] pure { x + 1 }\n";
        let provider = ProviderManifest {
            identity: "kani".to_owned(),
            advertises: vec![(
                Some("value-validity".to_owned()),
                Some("bounded".to_owned()),
            )],
            domains: Some(vec!["integer".to_owned()]),
            bounds: None,
            fairness_kinds: None,
            wire: None,
        };
        let registry = build_registry(&[provider.clone()]).expect("the Kani registry admits");
        let packages = fsl_model_intake::ModelPackageInput::new();
        let driven = crate::drive::drive(
            &FslCg,
            crate::CompileInput {
                source: SourceIdentity::new("agent-ix", "callback-generation-boundary"),
                path: "callback-generation-boundary.native",
                bytes: source.as_bytes(),
                package_name: "test:callback-generation-boundary",
                packages: &packages,
                limits: SpineLimits::default(),
                cancel: Cancel::new(),
            },
            &registry,
            None,
            crate::GenerationInput {
                kani: Some(crate::KaniInput {
                    ceilings: cg::ProofCeilings {
                        memory_bytes: NonZeroU64::new(64 * 1024 * 1024)
                            .expect("positive proof ceiling"),
                        wall_clock: std::time::Duration::from_secs(30),
                    },
                    subject_path: "crate::subject",
                    unwind: 1,
                }),
                scalar_execution: None,
            },
        )
        .expect("the source fixture produces one real routed generation item");
        assert_eq!(driven.request_items.len(), 1);
        assert_eq!(driven.routed.len(), 1);

        let checked = Arc::new(driven.checked().clone());
        let items = driven.request_items.clone();
        let partition = ExportPartition {
            bound_indices: vec![0],
            item_refusals: Vec::new(),
        };
        let requirements = driven.package().package().checker_record().requirements();
        let lowered =
            crate::drive::lower_driver_request(&checked, &items, &partition, requirements)
                .expect("the driver's real FSL requirement lowers");
        let candidate = Candidate::new(BackendId::new("kani"));
        let domains = ["integer"];
        let descriptor = fsl_route::descriptor_from_manifest(
            candidate.clone(),
            fsl_route::ProviderOrigin::Linked,
            fsl_route::ProviderParty::FirstParty,
            [(Some("value-validity"), Some("bounded"))],
            fsl_route::ManifestMembers {
                domains: Some(&domains),
                ..fsl_route::ManifestMembers::default()
            },
        )
        .expect("the same provider kind is admitted");
        let descriptor: cg::NegotiationDescriptor = descriptor.into();
        let occurrence = items[0].occurrence().clone();
        Fixture {
            checked,
            items,
            lowered,
            descriptor,
            candidate,
            request: GenerateRequestItem {
                claim: "inc".to_owned(),
                kind: "value-validity".to_owned(),
                backend: Some("kani".to_owned()),
                target: GenerateTarget::ProofHarness,
                required: true,
                kani: Some(GenerateKaniContext {
                    memory_bytes: 64 * 1024 * 1024,
                    wall_clock_ms: 30_000,
                    subject_path: "crate::subject".to_owned(),
                    unwind: 1,
                }),
            },
            occurrence,
        }
    }

    fn call_codegen(
        fixture: &Fixture,
        budget: &mut NativeJoinBudget,
        cancel: &Cancel,
        positions: &[cg::ContractRequestPosition],
    ) -> Result<cg::RoutedGeneration, cg::RoutedGenerationError> {
        let request_item = fixture.items.first().expect("the fixture item is retained");
        let node_id =
            resolve_checked_node(checked_node_keys(&fixture.checked), request_item.node(), 0)
                .expect("the item node is in the admitted package")
                .clone();
        let routed = cg::RoutedGenerationItem::from_descriptor(
            0,
            node_id,
            fixture.candidate.clone(),
            &fixture.descriptor,
        )
        .expect("the candidate descriptor admits the routed item")
        .with_scalar_selection(
            &fixture.lowered.contract_package,
            fixture.lowered.result_selections[0].clone(),
        )
        .with_requirement(
            fixture.lowered.requirements[0]
                .clone()
                .expect("the selected arithmetic item has its requirement"),
        );
        let contexts = cg::GenerationContexts {
            kani: Some(cg::KaniGenerationContext {
                ceilings: cg::ProofCeilings {
                    memory_bytes: NonZeroU64::new(64 * 1024 * 1024)
                        .expect("positive proof ceiling"),
                    wall_clock: std::time::Duration::from_secs(30),
                },
                unwind: 1_u32.into(),
                requirement_records: &fixture.lowered.records,
            }),
        };
        let mut generation = cg::GenerationContext::new(budget, cancel);
        cg::generate_routed(
            &mut generation,
            &fixture.checked,
            &fixture.lowered.contract_package,
            positions,
            &[routed],
            &contexts,
        )
    }

    fn assert_selected_claim_failure(
        fixture: &Fixture,
        error: cg::RoutedGenerationError,
        expected_result: GenerateItemResult,
        expected_code: &str,
    ) {
        let execution = generation_error_execution(0, &fixture.request, &fixture.occurrence, error);
        assert_eq!(execution.settlement.result(), expected_result);
        let rendered = format!("{:?}", execution.settlement);
        assert!(rendered.contains(expected_code), "{rendered}");
        assert!(
            rendered.contains("inc"),
            "the selected claim is retained: {rendered}"
        );
        assert!(rendered.contains("request_index"), "{rendered}");
    }

    #[test]
    fn callback_maps_a_real_generation_budget_denial_at_the_selected_claim() {
        let fixture = fixture();
        let mut full_budget = NativeJoinBudget::new(16_000_000, 1_000_000);
        let successful = call_codegen(
            &fixture,
            &mut full_budget,
            &Cancel::new(),
            &fixture.lowered.positions,
        )
        .expect("the funded baseline call succeeds");
        assert_eq!(successful.items.len(), 1);
        let required_work = full_budget.consumed().work;
        assert!(required_work > 0, "the generation call consumes work");

        let mut one_short = NativeJoinBudget::new(required_work - 1, 1_000_000);
        let error = call_codegen(
            &fixture,
            &mut one_short,
            &Cancel::new(),
            &fixture.lowered.positions,
        )
        .expect_err("one unit below the real funded call refuses");
        assert!(matches!(
            &error,
            cg::RoutedGenerationError::Kani(cg::KaniObligationError::Stopped(stop))
                if stop.code() == filament_contract_model::CheckedTraversalBudgetErrorCode::Exhausted
        ));
        assert_selected_claim_failure(
            &fixture,
            error,
            GenerateItemResult::Incomplete,
            "resource_exhausted",
        );
    }

    #[test]
    fn callback_maps_cancellation_observed_inside_a_real_generation_call() {
        let fixture = fixture();
        let calls = Arc::new(AtomicUsize::new(0));
        let handle = Arc::new(Mutex::new(None::<Cancel>));
        let calls_in_observer = Arc::clone(&calls);
        let handle_in_observer = Arc::clone(&handle);
        let cancel = Cancel::observing(move || {
            if calls_in_observer.fetch_add(1, Ordering::SeqCst) == 0 {
                handle_in_observer
                    .lock()
                    .expect("cancel token lock")
                    .as_ref()
                    .expect("the token is installed before generation")
                    .cancel(CancelCause::Requested);
            }
        });
        *handle.lock().expect("cancel token lock") = Some(cancel.clone());
        let mut budget = NativeJoinBudget::new(16_000_000, 1_000_000);
        let error = call_codegen(&fixture, &mut budget, &cancel, &fixture.lowered.positions)
            .expect_err("the callback's real CG call observes cancellation");
        assert!(matches!(
            &error,
            cg::RoutedGenerationError::Kani(cg::KaniObligationError::Stopped(
                filament_contract_model::CheckedTraversalBudgetError::Cancelled {
                    cause: CancelCause::Requested,
                    ..
                }
            ))
        ));
        assert!(calls.load(Ordering::SeqCst) > 0);
        assert_selected_claim_failure(&fixture, error, GenerateItemResult::Incomplete, "cancelled");
    }

    #[test]
    fn scalar_selection_mismatch_remains_a_typed_refusal() {
        let fixture = fixture();
        let mut positions = fixture.lowered.positions.clone();
        let Some(cg::ContractRequestPosition::DriverItem {
            result_selection, ..
        }) = positions.first_mut()
        else {
            panic!("the real callback fixture starts with its selected item");
        };
        *result_selection = cg::ContractDriverResultSelection::NotApplicable;
        let mut budget = NativeJoinBudget::new(16_000_000, 1_000_000);
        let error = call_codegen(&fixture, &mut budget, &Cancel::new(), &positions)
            .expect_err("the selected scalar mismatch is a typed request refusal");
        assert!(matches!(
            &error,
            cg::RoutedGenerationError::ScalarSelectionMismatch { request_index: 0 }
        ));
        assert_selected_claim_failure(
            &fixture,
            error,
            GenerateItemResult::Refusal,
            "invalid-request",
        );
    }
}
