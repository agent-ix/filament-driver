// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;

use filament_contract_model::SelectedExactIdentities;
use filament_exact::{Bounds, Stop, StorageBudget, StorageClass, ValueLimits};
use fsl_analyze::analyze::document::{SubjectSelection, ValueClaim};
use fsl_command::command::{
    ClaimRoute, GenerateDispatch, GeneratePackageInputs, GenerateProofTarget,
    GenerateSourceAcquisitionRefusal, GenerateSourceHandoff,
};
use fsl_foundation::{Setting, SettingLimits};
use fsl_package_read::{IdentityJoinFailure, IdentityWitnessRefusal, ReadIdentityRows};

fn invalid_monitor_backend_settlement(
    index: usize,
    item: &GenerateRequestItem,
) -> GenerateSettlement {
    let diagnostic = OutcomeDiagnostic::new(
        Some("invalid-backend"),
        "invalid_capability",
        Some(OutcomeLocus::Document {
            document: None,
            path: None,
            pointer: format!("/items/{index}/backend"),
            object: None,
            member: Some("backend".to_owned()),
        }),
        "the runtime-monitor target does not accept an explicit backend",
    )
    .with_details(Some(serde_json::Map::from_iter([
        ("request_index".to_owned(), serde_json::json!(index)),
        ("backend".to_owned(), serde_json::json!(item.backend)),
        ("kind".to_owned(), serde_json::json!(item.kind)),
        ("claim".to_owned(), serde_json::json!(item.claim)),
        ("target".to_owned(), serde_json::json!(item.target.as_str())),
    ])));
    GenerateSettlement::from_diagnostic(GenerateTerminal::InvalidRequest, diagnostic)
}

/// Driver implementation of FSL's native-generate lifecycle callback.
///
/// The registry is borrowed from the same admitted provider set used to build
/// the CLI manifest, so candidate computation and the manifest passed to CG
/// share one registration snapshot.
pub struct GenerateDriver<'a> {
    registry: &'a AdmittedRegistry,
    generation_storage_limit: u64,
    value_limits: ValueLimits,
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
            generation_storage_limit: bound(Setting::I2NativeJoinStorage),
            value_limits: fsl_foundation::setting::default_value_limits(),
        }
    }

    /// Bound this invocation's selection, lowering, negotiation and generation
    /// by the caller's value limits. `CommandLimits::bounds` does not list
    /// `value.*` settings, so the caller supplies them here.
    #[must_use]
    #[implements("FR-003-AC-10")]
    pub fn with_value_limits(mut self, value_limits: ValueLimits) -> Self {
        self.value_limits = value_limits;
        self
    }
}

/// Driver-owned lowering and negotiation state for FSL generation callbacks.
pub struct GeneratePreparedState {
    checked: Arc<CheckedPackageV2>,
    source_handoff: Option<GenerateSourceHandoff>,
    lowered: Option<LoweredDriverRequest>,
    descriptors: Vec<cg::NegotiationDescriptor>,
    routed: Vec<Routed>,
    items: Vec<RequirementItem>,
    request_indexes: Vec<usize>,
    /// A function claim carries its checked callable when it has a clause.
    function_claims: BTreeMap<usize, Option<CheckedNodeId>>,
    /// The original strict identity join for selected Kani function clauses.
    exact_identities: Option<Result<SelectedExactIdentities, IdentityJoinFailure>>,
    bounds: Bounds,
    storage: StorageBudget,
    monitor_digest: Option<String>,
}

struct PreparedPackageItems {
    checked: Arc<CheckedPackageV2>,
    items: Vec<Option<RequirementItem>>,
    selections: Vec<GenerateSelection>,
    function_claims: BTreeMap<usize, Option<CheckedNodeId>>,
    source_identity_rows: Option<ReadIdentityRows>,
}

impl GeneratePrepared for GeneratePreparedState {
    fn checked_package(&self) -> &CheckedPackageV2 {
        &self.checked
    }

    fn source_handoff(&self) -> Option<&GenerateSourceHandoff> {
        self.source_handoff.as_ref()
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
        let bounds = Bounds::new(self.value_limits, cancel.clone());
        let storage = StorageBudget::new(StorageClass::Workspace, self.generation_storage_limit);
        let registry_entries = registry_entries(self.registry)?;
        let needs_monitor_digest = requested
            .iter()
            .any(|item| item.target == GenerateTarget::RuntimeMonitor && item.backend.is_none());
        let (prepared, requirement_map, package_projection, monitor_digest, source_handoff) =
            match inputs {
                GenerateAdmittedInputs::Source(source) => {
                    let handoff = source.acquire().map_err(source_acquisition_settlement)?;
                    let requirements = handoff
                        .source_unit()
                        .package()
                        .checker_record()
                        .requirements();
                    let emitted = handoff.emitted();
                    let digest = needs_monitor_digest
                        .then(|| crate::monitor::emit::package_digest(emitted.package().bytes()));
                    let prepared = select_source_generate_items(
                        self.registry,
                        Arc::clone(handoff.checked_package()),
                        emitted.emission(),
                        source.subject(),
                        requirements,
                        requested,
                        &bounds,
                        &storage,
                    )?;
                    (
                        prepared,
                        Some(requirements.clone()),
                        None,
                        digest,
                        Some(handoff),
                    )
                }
                GenerateAdmittedInputs::Package(package) => {
                    let prepared =
                        self.prepare_package_items(package, requested, cancel, &bounds, &storage)?;
                    let digest = needs_monitor_digest
                        .then(|| crate::monitor::emit::package_digest(package.package_bytes()));
                    (prepared, None, Some(package), digest, None)
                }
            };

        if let Some(cause) = cancel.cause() {
            return Err(incomplete_settlement(cause));
        }

        let PreparedPackageItems {
            checked,
            items: selected_items,
            mut selections,
            function_claims,
            source_identity_rows,
        } = prepared;
        let rows = GeneratePackageRequirementRows::new(&checked, &bounds, &storage);

        let request_indexes = selected_items
            .iter()
            .enumerate()
            .filter_map(|(request_index, item)| item.as_ref().map(|_| request_index))
            .collect::<Vec<_>>();
        if request_indexes.is_empty() {
            return Ok((
                GeneratePreparedState {
                    checked,
                    source_handoff,
                    lowered: None,
                    descriptors: Vec::new(),
                    routed: Vec::new(),
                    items: Vec::new(),
                    request_indexes,
                    function_claims,
                    exact_identities: None,
                    bounds,
                    storage,
                    monitor_digest,
                },
                selections,
                registry_entries,
            ));
        }
        let (packed_items, partition, lowered) = prepare_codegen_inputs(
            &checked,
            &selected_items,
            &request_indexes,
            requirement_map.as_ref(),
            package_projection.as_deref().map(Box::as_ref),
            &function_claims,
            &bounds,
            &storage,
        )?;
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
        let mut prepared_envelope = envelope(
            self.registry,
            manifests,
            &checked,
            &packed_items,
            &partition,
            &named_backends,
            &lowered,
        )
        .map_err(driver_refusal_settlement)?;
        // Negotiate the backend for checked function declarations. Their
        // original body and target are selected by the proof job at dispatch.
        for (request_index, envelope_item) in request_indexes
            .iter()
            .zip(&mut prepared_envelope.envelope.items)
        {
            if function_claims.contains_key(request_index) {
                envelope_item.kani_input = Some(cg::KaniRequestInput::CheckedRuleByLinkedProvider);
            }
        }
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
                &bounds,
                &storage,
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
        for settlement in settlements {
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
            let cg_disposition = settlement.backend.map(|backend| backend.disposition);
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
                        &bounds,
                        &storage,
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
            let diagnostic = match diagnostic {
                Some(diagnostic) => match outcome_diagnostic(
                    diagnostic,
                    locus,
                    &item.claim,
                    item.target.as_str(),
                    selected_backend,
                    &bounds,
                    &storage,
                ) {
                    Ok(diagnostic) => Some(GenerateDispositionDiagnostic::new(diagnostic)),
                    Err(stop) => {
                        selections[index] = GenerateSelection::Settled(driver_refusal_settlement(
                            DriverRefusal::LoweringStopped(stop),
                        ));
                        continue;
                    }
                },
                None => None,
            };
            selections[index] = GenerateSelection::from_disposition(disposition, diagnostic)
                .map_err(|_| {
                    internal_generate_settlement(
                        GenerateInvariant::DispositionMissingTypedDiagnostic,
                    )
                })?;
        }
        // An FR-290 `supported` disposition is selected only after the route
        // step confirms it belongs to this item's admitted candidate set.
        let mut needs_exact_identities = false;
        for route in &routed {
            let index = request_indexes[route.request_index];
            needs_exact_identities |= route.backend().as_str() == "kani"
                && requested[index].target == GenerateTarget::ProofHarness
                && function_claims.get(&index).is_some_and(Option::is_some);
            selections[index] = GenerateSelection::Selected {
                backend: route.backend().as_str().to_owned(),
            };
        }
        let exact_identities = needs_exact_identities.then(|| {
            let rows = match package_projection.as_deref() {
                Some(package) => package.identity_rows(),
                None => source_identity_rows
                    .as_ref()
                    .ok_or(IdentityWitnessRefusal::Missing)?,
            };
            rows.selected(&checked, &bounds, &storage)
        });
        Ok((
            GeneratePreparedState {
                checked,
                source_handoff,
                lowered: Some(lowered),
                descriptors: prepared_envelope.generation_descriptors,
                routed,
                items: packed_items,
                request_indexes,
                function_claims,
                exact_identities,
                bounds,
                storage,
                monitor_digest,
            },
            selections,
            registry_entries.clone(),
        ))
    }

    #[implements("FSpec-FR-834-AC-1")]
    #[implements("FSpec-FR-834-AC-6")]
    #[implements("FSpec-FR-834-AC-23")]
    fn generate_item(
        &mut self,
        prepared: &Self::Prepared,
        dispatch: &GenerateDispatch<'_>,
    ) -> GenerateExecution {
        let request_index = dispatch.request().get();
        let item = dispatch.item();
        let backend = dispatch.backend();
        let claim = dispatch.claim();
        if item.target == GenerateTarget::RuntimeMonitor {
            return generate_runtime_monitor(prepared, request_index, item, claim);
        }
        if item.target != GenerateTarget::ProofHarness {
            return GenerateExecution {
                settlement: selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    backend,
                    "the selected backend has no generator arm for this target",
                    &prepared.bounds,
                    &prepared.storage,
                )
                .map(GenerateSettlement::unsupported)
                .unwrap_or_else(|stop| {
                    driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                }),
                artifacts: Vec::new(),
            };
        }
        let function = prepared.function_claims.get(&request_index);
        if function.is_some_and(Option::is_none) {
            return GenerateExecution {
                settlement: selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    backend,
                    "no harness is generated for a function claim",
                    &prepared.bounds,
                    &prepared.storage,
                )
                .map(GenerateSettlement::unsupported)
                .unwrap_or_else(|stop| {
                    driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                }),
                artifacts: Vec::new(),
            };
        }
        let Some(job) = dispatch.proof() else {
            return internal_generate_execution(GenerateInvariant::SelectedClaimOccurrenceMismatch);
        };
        match dispatch.proof_target() {
            Some(GenerateProofTarget::Checked(_)) => {}
            Some(GenerateProofTarget::NativeInvariant(_)) => {
                let (bounds, storage) = dispatch.owner();
                return GenerateExecution {
                    settlement: selected_unsupported_diagnostic(
                        request_index,
                        item,
                        claim,
                        backend,
                        "the selected generator has no complete native invariant renderer for the initial and preservation members",
                        bounds,
                        storage,
                    )
                    .map(GenerateSettlement::unsupported)
                    .unwrap_or_else(|stop| {
                        driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                    }),
                    artifacts: Vec::new(),
                };
            }
            _ => {
                return internal_generate_execution(
                    GenerateInvariant::SelectedClaimOccurrenceMismatch,
                );
            }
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
        let route = match selected_route(
            &prepared.routed,
            packed_index,
            backend,
            request_item.occurrence(),
            claim.occurrence(),
        ) {
            Ok(route) => route,
            Err(error) => return internal_generate_execution(error),
        };
        let Some(descriptor) = prepared
            .descriptors
            .iter()
            .find(|entry| entry.identity() == route.backend().as_str())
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
        let routed = match cg::RoutedGenerationItem::from_descriptor(
            packed_index,
            node_id,
            route.candidate.clone(),
            descriptor,
        ) {
            Ok(routed) => routed,
            Err(_) => {
                return internal_generate_execution(
                    GenerateInvariant::AdmittedBackendRouteRejectedByCodegen,
                );
            }
        };
        let function = function.and_then(Option::as_ref);
        let routed = match function {
            Some(declaration) => {
                let obligation = match fsl_package_base::ObligationIdentity::from_claim_occurrence(
                    claim.occurrence(),
                ) {
                    Ok(obligation) => obligation,
                    Err(error) => {
                        return internal_generate_execution(GenerateInvariant::FslStageFault(
                            error.to_string(),
                        ))
                    }
                };
                routed.with_checked_value_clause(declaration.clone(), obligation)
            }
            None => routed.with_scalar_selection(
                &lowered.contract_package,
                lowered.result_selections[packed_index].clone(),
            ),
        };
        let Some(requirement) = lowered.requirements.get(packed_index).cloned().flatten() else {
            return internal_generate_execution(
                GenerateInvariant::SelectedValueValidityMissingProjection,
            );
        };
        let routed = [routed.with_requirement(requirement)];
        let (_, storage) = dispatch.owner();
        let generation_owner = (&prepared.bounds, storage);
        let job_loan = if backend == "kani" && function.is_some() {
            let identities = match &prepared.exact_identities {
                Some(Ok(identities)) => identities,
                Some(Err(error)) => {
                    let stop = match error {
                        IdentityJoinFailure::Rows(rows) => rows.stop(),
                        IdentityJoinFailure::Witness(_) => None,
                    };
                    if let Some(stop) = stop {
                        return caller_generation_refusal(
                            request_index,
                            item,
                            claim.occurrence(),
                            DriverRefusal::LoweringStopped(stop.clone()),
                        );
                    }
                    return internal_generate_execution(GenerateInvariant::FslStageFault(
                        error.to_string(),
                    ));
                }
                None => {
                    return internal_generate_execution(GenerateInvariant::FslStageFault(
                        IdentityWitnessRefusal::Missing.to_string(),
                    ));
                }
            };
            routed[0]
                .loan_proof_job(&prepared.checked, job, identities, generation_owner)
                .map(|(loan, targets)| (Some(loan), targets))
        } else {
            routed[0]
                .check_proof_job(&prepared.checked, job, dispatch.owner())
                .map(|targets| (None, targets))
        };
        let (proof_job, protocol_targets) = match job_loan {
            Ok(loan) => loan,
            Err(cg::RoutedProofRefusal::Selection(
                fsl_package_read::proof::ProofSelectionRefusal::Stopped(stop),
            )) => {
                return caller_generation_refusal(
                    request_index,
                    item,
                    claim.occurrence(),
                    DriverRefusal::LoweringStopped(stop),
                );
            }
            Err(refusal) => {
                return internal_generate_execution(GenerateInvariant::FslStageFault(
                    refusal.to_string(),
                ));
            }
        };
        if let Some(target) = protocol_targets.as_slice().first() {
            return unsupported_protocol_target(dispatch, target);
        }
        let Some(memory_bytes) = std::num::NonZeroU64::new(kani.memory_bytes) else {
            return internal_generate_execution(GenerateInvariant::AdmittedKaniMemoryCeilingZero);
        };
        let ceilings = cg::ProofCeilings {
            memory_bytes,
            wall_clock: std::time::Duration::from_millis(kani.wall_clock_ms),
        };
        let contexts = cg::GenerationContexts {
            kani: Some(cg::KaniGenerationContext {
                ceilings,
                unwind: cg::kani::abi::KaniUnwind::Explicit(u32::from(kani.unwind)),
                requirement_records: &lowered.records,
            }),
            proof_jobs: proof_job.as_slice(),
        };
        let mut context = cg::GenerationContext::new(prepared.bounds.clone(), storage.clone());
        let generation = match cg::generate_routed(
            &mut context,
            &prepared.checked,
            &lowered.contract_package,
            &lowered.positions,
            &routed,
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
            cg::KindOutput::Kani { record, harness } => {
                let artifacts = harness
                    .as_deref()
                    .map(|harness| (&harness.rust, &harness.record))
                    .or_else(|| {
                        generation
                            .value_clause_harness(packed_index)
                            .map(|harness| (&harness.rust, &harness.record))
                    });
                let Some((rust, identity)) = artifacts else {
                    return GenerateExecution {
                        settlement: selected_unsupported_diagnostic(
                            request_index,
                            item,
                            claim,
                            backend,
                            "CG did not emit a harness for the selected item",
                            &prepared.bounds,
                            &prepared.storage,
                        )
                        .map(GenerateSettlement::unsupported)
                        .unwrap_or_else(|stop| {
                            driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                        }),
                        artifacts: Vec::new(),
                    };
                };
                let mut artifacts = Vec::new();
                let mut add_artifact = |kind: &str, path: &str, bytes: Vec<u8>| {
                    let source_map = vec![GenerateSourceMapEntry::whole_artifact(
                        claim.occurrence(),
                        bytes.len(),
                        &prepared.bounds,
                        &prepared.storage,
                    )?];
                    artifacts.push(GenerateArtifact {
                        kind: kind.to_owned(),
                        identity: path.to_owned(),
                        bytes,
                        source_map,
                    });
                    Ok::<(), Stop>(())
                };
                if let Err(stop) = add_artifact(
                    "proof-harness",
                    &rust.path,
                    rust.contents.as_bytes().to_vec(),
                ) {
                    return caller_generation_refusal(
                        request_index,
                        item,
                        claim.occurrence(),
                        DriverRefusal::LoweringStopped(stop),
                    );
                }
                if let Err(stop) = add_artifact(
                    "proof-harness-record",
                    &identity.path,
                    identity.contents.as_bytes().to_vec(),
                ) {
                    return caller_generation_refusal(
                        request_index,
                        item,
                        claim.occurrence(),
                        DriverRefusal::LoweringStopped(stop),
                    );
                }
                for artifact in generation.oracle_artifacts.as_deref().unwrap_or_default() {
                    if let Err(stop) = add_artifact(
                        "oracle",
                        &artifact.path,
                        artifact.contents.as_bytes().to_vec(),
                    ) {
                        return caller_generation_refusal(
                            request_index,
                            item,
                            claim.occurrence(),
                            DriverRefusal::LoweringStopped(stop),
                        );
                    }
                }
                match serde_json::to_vec(record.as_ref()) {
                    Ok(bytes) => {
                        if let Err(stop) =
                            add_artifact("obligation-record", "obligation-record.json", bytes)
                        {
                            return caller_generation_refusal(
                                request_index,
                                item,
                                claim.occurrence(),
                                DriverRefusal::LoweringStopped(stop),
                            );
                        }
                    }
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
            cg::KindOutput::Process => GenerateExecution {
                settlement: selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    backend,
                    "the selected backend has no generator arm for this target",
                    &prepared.bounds,
                    &prepared.storage,
                )
                .map(GenerateSettlement::unsupported)
                .unwrap_or_else(|stop| {
                    driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                }),
                artifacts: Vec::new(),
            },
            cg::KindOutput::PackageRefused => {
                internal_generate_execution(GenerateInvariant::PackageRefusalAfterSelectedBackend)
            }
        }
    }
}

/// Refuse an admitted protocol target before the legacy renderer can skip it.
#[implements("FSpec-FR-834-AC-6")]
fn unsupported_protocol_target(
    dispatch: &GenerateDispatch<'_>,
    target: &fsl_package_read::proof::ProtocolTarget<'_>,
) -> GenerateExecution {
    let (bounds, storage) = dispatch.owner();
    let carrier = target.carrier();
    let package = carrier.package();
    let mut carrier_position = None;
    let mut target_position = None;
    for (index, node) in package.resolved_graph().nodes.iter().enumerate() {
        if let Err(stop) = bounds.poll() {
            return caller_generation_refusal(
                dispatch.request().get(),
                dispatch.item(),
                dispatch.claim().occurrence(),
                DriverRefusal::LoweringStopped(stop),
            );
        }
        if std::ptr::eq(node, carrier.original()) {
            carrier_position = Some(index);
        }
        if std::ptr::eq(node, target.target()) {
            target_position = Some(index);
        }
        if carrier_position.is_some() && target_position.is_some() {
            break;
        }
    }
    let (Some(carrier_position), Some(target_position)) = (carrier_position, target_position)
    else {
        return internal_generate_execution(GenerateInvariant::SelectedClaimOccurrenceMismatch);
    };
    let settlement = selected_unsupported_diagnostic(
        dispatch.request().get(),
        dispatch.item(),
        dispatch.claim(),
        dispatch.backend(),
        "the selected generator has no renderer for the reached protocol target",
        bounds,
        storage,
    )
    .map(|diagnostic| {
        let mut details = diagnostic.details().cloned().unwrap_or_default();
        details.insert(
            "protocol_target".to_owned(),
            serde_json::json!({
                "package": package.name(),
                "carrier_pointer": format!("/semantic_graph/nodes/{carrier_position}/body/target"),
                "role": carrier.site().role.as_wire(),
                "ordinal": carrier.site().ordinal,
                "target_pointer": format!("/semantic_graph/nodes/{target_position}"),
                "target_name": target.target().declaration.as_ref().map(|name| &name.qualified_name),
            }),
        );
        GenerateSettlement::unsupported(diagnostic.with_details(Some(details)))
    })
    .unwrap_or_else(|stop| driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)));
    GenerateExecution {
        settlement,
        artifacts: Vec::new(),
    }
}

#[implements("FSpec-FR-834-AC-6")]
fn selected_route<'a>(
    routes: &'a [Routed],
    packed_index: usize,
    backend: &str,
    expected: &OccurrenceKey,
    selected: &OccurrenceKey,
) -> Result<&'a Routed, GenerateInvariant> {
    if expected != selected {
        return Err(GenerateInvariant::SelectedClaimOccurrenceMismatch);
    }
    routes
        .iter()
        .find(|route| route.request_index == packed_index && route.backend().as_str() == backend)
        .ok_or(GenerateInvariant::SelectedBackendRouteMismatch)
}

fn generation_error_execution(
    request_index: usize,
    item: &GenerateRequestItem,
    occurrence: &OccurrenceKey,
    error: cg::RoutedGenerationError,
) -> GenerateExecution {
    match &error {
        cg::RoutedGenerationError::Stopped(stop) => caller_generation_refusal(
            request_index,
            item,
            occurrence,
            DriverRefusal::LoweringStopped(stop.clone()),
        ),
        cg::RoutedGenerationError::Package(cg::PackageRequestError::Stopped(stop)) => {
            caller_generation_refusal(
                request_index,
                item,
                occurrence,
                DriverRefusal::LoweringStopped(stop.clone()),
            )
        }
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
            | cg::KaniObligationError::CheckedGraphRefused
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
            "reason".to_owned(),
            serde_json::json!(format!("{refusal:?} at {occurrence:?}")),
        ),
    ])));
    GenerateExecution {
        settlement: GenerateSettlement::from_diagnostic(terminal, diagnostic),
        artifacts: Vec::new(),
    }
}

#[implements("FSpec-FR-834-AC-1")]
#[implements("FSpec-FR-834-AC-6")]
fn select_source_generate_items(
    registry: &AdmittedRegistry,
    checked: Arc<CheckedPackageV2>,
    emission: &fsl_package_base::Emission,
    subject: &SubjectSelection,
    requirement_map: &RequirementMap,
    requested: &[GenerateRequestItem],
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<PreparedPackageItems, GenerateSettlement> {
    let cancel = bounds.cancel();
    let rows = GeneratePackageRequirementRows::new(&checked, bounds, storage);
    let mut identities = None;
    let mut items: Vec<_> = std::iter::repeat_with(|| None)
        .take(requested.len())
        .collect();
    let mut selections = Vec::with_capacity(requested.len());
    let mut function_claims = BTreeMap::new();
    for (request_index, item) in requested.iter().enumerate() {
        if cancel.poll() {
            return Err(incomplete_settlement(
                cancel
                    .cause()
                    .unwrap_or(filament_exact::CancelCause::Requested),
            ));
        }
        if item.target == GenerateTarget::RuntimeMonitor {
            selections.push(if item.backend.is_some() {
                GenerateSelection::Settled(invalid_monitor_backend_settlement(request_index, item))
            } else {
                GenerateSelection::Selected {
                    backend: "runtime-monitor".to_owned(),
                }
            });
            continue;
        }
        let kind = fsl_semantics_check::check::capability_from_wire(&item.kind);
        let table_claim = rows.claim_context(&item.claim);
        let function = if matches!(
            &table_claim,
            Err(GeneratePackageItemError::ClaimNameUnresolved { .. })
        ) && matches!(kind, Ok(Capability::ValueValidity))
        {
            match rows.claim_route(&item.claim, Capability::ValueValidity) {
                Ok(ClaimRoute::FunctionClause(function)) => Some(function),
                Ok(ClaimRoute::Row(_)) => None,
                Err(error) => {
                    selections.push(GenerateSelection::Settled(package_item_settlement(
                        error,
                        request_index,
                        item,
                        None,
                        bounds,
                        storage,
                    )));
                    continue;
                }
            }
        } else {
            None
        };
        let claim = match table_claim {
            Ok(claim) => Some(claim),
            Err(_) if function.is_some() => None,
            Err(error) => {
                selections.push(GenerateSelection::Settled(package_item_settlement(
                    error,
                    request_index,
                    item,
                    None,
                    bounds,
                    storage,
                )));
                continue;
            }
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(_) => {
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
                    selections.push(GenerateSelection::Settled(invalid_backend_settlement(
                        request_index,
                        item,
                    )));
                    continue;
                }
            },
            None => None,
        };
        let settlement = generic_unsupported_diagnostic(
            request_index,
            item,
            claim.as_ref(),
            "selected backend generation adapter is not available for this target",
            bounds,
            storage,
        )
        .map(GenerateSettlement::unsupported)
        .unwrap_or_else(|stop| driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)));
        if let Some(function) = function {
            let identity_rows = match &mut identities {
                Some(rows) => rows,
                missing @ None => missing.insert(
                    fsl_package_read::source_read::identity_rows(
                        emission, &checked, bounds, storage,
                    )
                    .map_err(source_identity_failure)?,
                ),
            };
            let supplied = GeneratePackageRequirementRows::with_supply(
                &checked,
                identity_rows,
                None,
                bounds,
                storage,
            );
            match supplied.function_clause_context(&function, request_index, subject) {
                Ok((requirements, evidence, parts)) => {
                    let candidates =
                        route_candidates(&requirements, evidence, registry, named.as_ref());
                    items[request_index] = Some(RequirementItem::from_parts(parts, candidates));
                    function_claims.insert(request_index, value_clause_declaration(&function));
                    selections.push(GenerateSelection::Settled(settlement));
                }
                Err(error) => selections.push(GenerateSelection::Settled(package_item_settlement(
                    error,
                    request_index,
                    item,
                    None,
                    bounds,
                    storage,
                ))),
            }
            continue;
        }
        let Some(claim) = claim else {
            return Err(internal_generate_settlement(
                GenerateInvariant::SelectedRequestIndexLost,
            ));
        };
        let all_for_name = items_from_requirements(requirement_map, registry, named.as_ref());
        let matches = all_for_name
            .into_iter()
            .filter(|candidate| {
                candidate.occurrence() == claim.occurrence() && candidate.kind() == kind
            })
            .collect::<Vec<_>>();
        let [matched] = matches.as_slice() else {
            selections.push(GenerateSelection::Settled(package_item_settlement(
                GeneratePackageItemError::ClaimKindUnresolved {
                    claim: item.claim.clone(),
                    kind: item.kind.clone(),
                },
                request_index,
                item,
                Some(&claim),
                bounds,
                storage,
            )));
            continue;
        };
        let mut parts = matched
            .parts(bounds, storage)
            .map_err(|stop| driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)))?;
        parts.index = fsl_foundation::RequestIndex::new(request_index);
        items[request_index] = Some(RequirementItem::from_parts(
            parts,
            matched.candidates().clone(),
        ));
        selections.push(GenerateSelection::Settled(settlement));
    }
    Ok(PreparedPackageItems {
        checked,
        items,
        selections,
        function_claims,
        source_identity_rows: identities,
    })
}

fn value_clause_declaration(claim: &ValueClaim) -> Option<CheckedNodeId> {
    match claim {
        ValueClaim::Clause { function, .. } => Some(function.node.clone()),
        ValueClaim::NotAForm { .. } | ValueClaim::Pending { .. } => None,
    }
}

fn source_identity_failure(error: fsl_package_read::IdentityFileRefusal) -> GenerateSettlement {
    use fsl_package_read::IdentityFileRefusal;
    let stop = match &error {
        IdentityFileRefusal::Stopped(stop) => Some(stop),
        IdentityFileRefusal::Rows(rows) => rows.stop(),
        _ => None,
    };
    match stop {
        Some(stop) => driver_refusal_settlement(DriverRefusal::LoweringStopped(stop.clone())),
        None => internal_generate_settlement(GenerateInvariant::FslStageFault(error.to_string())),
    }
}

fn package_item_settlement(
    error: GeneratePackageItemError,
    request_index: usize,
    item: &GenerateRequestItem,
    claim: Option<&GenerateClaimContext>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> GenerateSettlement {
    match error.settlement_for_item(request_index, item, claim, bounds, storage) {
        Ok(settlement) => settlement,
        Err(error) => package_item_stopped_settlement(error, request_index, item),
    }
}

fn package_item_stopped_settlement(
    error: GeneratePackageItemError,
    request_index: usize,
    item: &GenerateRequestItem,
) -> GenerateSettlement {
    if let GeneratePackageItemError::Stopped(record) = &error {
        return driver_refusal_settlement(DriverRefusal::PackageItemStopped(Box::new(
            record.clone(),
        )));
    }
    let stop = match &error {
        GeneratePackageItemError::NativeJoin { failure, .. } => failure.stop(),
        GeneratePackageItemError::FunctionClauseUnread {
            native_join: Some(failure),
            ..
        } => failure.stop(),
        _ => None,
    };
    match stop.cloned() {
        Some(stop) => driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)),
        None => internal_generate_settlement(GenerateInvariant::FslStageFault(format!(
            "non-stop package item error escaped settlement at request {request_index} for {}: {error:?}",
            item.claim
        ))),
    }
}

impl GenerateDriver<'_> {
    #[implements("FSpec-FR-834-AC-1")]
    #[implements("FSpec-FR-834-AC-6")]
    fn prepare_package_items(
        &self,
        package: &mut fsl_command::command::GeneratePackageInputs,
        requested: &[GenerateRequestItem],
        cancel: &Cancel,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<PreparedPackageItems, GenerateSettlement> {
        let checked = Arc::clone(package.shared_package());
        let mut items = Vec::with_capacity(requested.len());
        let mut selections = Vec::with_capacity(requested.len());
        let subject = package.subject().clone();
        let mut function_claims = BTreeMap::new();
        for (index, item) in requested.iter().enumerate() {
            if cancel.poll() {
                return Err(incomplete_settlement(
                    cancel
                        .cause()
                        .unwrap_or(filament_exact::CancelCause::Requested),
                ));
            }
            if item.target == GenerateTarget::RuntimeMonitor {
                items.push(None);
                selections.push(if item.backend.is_some() {
                    GenerateSelection::Settled(invalid_monitor_backend_settlement(index, item))
                } else {
                    GenerateSelection::Selected {
                        backend: "runtime-monitor".to_owned(),
                    }
                });
                continue;
            }
            let rows = package.requirement_rows(bounds, storage);
            let (claim, claim_error) = match rows.claim_context(&item.claim) {
                Ok(claim) => (Some(claim), None),
                Err(error) => (None, Some(error)),
            };
            let kind = match fsl_semantics_check::check::capability_from_wire(&item.kind) {
                Ok(kind) => kind,
                Err(_) => {
                    items.push(None);
                    let settlement = match claim_error {
                        Some(error) => {
                            package_item_settlement(error, index, item, None, bounds, storage)
                        }
                        None => invalid_kind_settlement(index, item),
                    };
                    selections.push(GenerateSelection::Settled(settlement));
                    continue;
                }
            };
            let route = rows.claim_route(&item.claim, kind);
            let route = match route {
                Ok(route) => route,
                Err(error) => {
                    items.push(None);
                    selections.push(GenerateSelection::Settled(package_item_settlement(
                        error,
                        index,
                        item,
                        claim.as_ref(),
                        bounds,
                        storage,
                    )));
                    continue;
                }
            };
            if let ClaimRoute::FunctionClause(function) = &route {
                function_claims.insert(index, value_clause_declaration(function));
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
            let (requirements, evidence, mut parts) =
                match package.route_context_for(&route, index, &subject, bounds, storage) {
                    Ok(context) => context,
                    Err(error) => {
                        items.push(None);
                        selections.push(GenerateSelection::Settled(package_item_settlement(
                            error,
                            index,
                            item,
                            claim.as_ref(),
                            bounds,
                            storage,
                        )));
                        continue;
                    }
                };
            parts.index = fsl_foundation::RequestIndex::new(index);
            let candidates =
                route_candidates(&requirements, evidence, self.registry, named.as_ref());
            items.push(Some(RequirementItem::from_parts(parts, candidates)));
            let settlement = generic_unsupported_diagnostic(
                index,
                item,
                claim.as_ref(),
                "selected backend generation adapter is not available for this target",
                bounds,
                storage,
            )
            .map(GenerateSettlement::unsupported)
            .unwrap_or_else(|stop| driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)));
            selections.push(GenerateSelection::Settled(settlement));
        }
        Ok(PreparedPackageItems {
            checked,
            items,
            selections,
            function_claims,
            source_identity_rows: None,
        })
    }
}

fn source_acquisition_settlement(refusal: GenerateSourceAcquisitionRefusal) -> GenerateSettlement {
    use GenerateSourceAcquisitionRefusal as Refusal;

    match refusal {
        Refusal::ParseUnavailable => {
            internal_generate_settlement(GenerateInvariant::ParsedProgramNotRetained)
        }
        Refusal::FrontEnd(failure) => front_end_failure_settlement(failure),
        Refusal::Profile(failure) => GenerateSettlement::from_profile_check_failure(failure)
            .unwrap_or_else(|_| {
                internal_generate_settlement(
                    GenerateInvariant::ProfileCheckFailureCouldNotBeWritten,
                )
            }),
        Refusal::PackageSelections(refusal) => compile_refusal_settlement(&refusal),
        Refusal::Handoff(refusal) => {
            driver_refusal_settlement(crate::handoff::generate_source_refusal(refusal))
        }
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
    bounds: &Bounds,
    storage: &StorageBudget,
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
            let mut detail = match item_detail(index, item, occurrence, bounds, storage) {
                Ok(detail) => detail,
                Err(stop) => {
                    return Ok(driver_refusal_settlement(DriverRefusal::LoweringStopped(
                        stop,
                    )));
                }
            };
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
    match unsupported_diagnostic_at(index, item, occurrence, &message, bounds, storage) {
        Ok(diagnostic) => Ok(GenerateSettlement::unsupported(diagnostic)),
        Err(stop) => Ok(driver_refusal_settlement(DriverRefusal::LoweringStopped(
            stop,
        ))),
    }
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
    use filament_exact::{Bounds, Cancel, NodeKey, PathSegment, StorageBudget, StorageClass};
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
        let (bounds, storage) = owners();
        let node = NodeKey::construct(
            "pkg".to_owned(),
            vec![PathSegment::Text("Small".to_owned())],
            0,
            &bounds,
            &storage,
        )
        .expect("a fixture key is admissible");
        OccurrenceKey::declaration(node, &bounds, &storage)
            .expect("the declaration fixture is admitted")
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
        let (bounds, storage) = owners();
        let node =
            fsl_foundation::node_wire::node_key_to_json(occurrence().node(), &bounds, &storage)
                .expect("fixture node fits the request owner");
        json!({"node": node.to_string(), "role": "declaration", "ordinal": 0})
    }

    fn occurrence_text() -> String {
        occurrence_json().to_string()
    }

    fn owners() -> (Bounds, StorageBudget) {
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 1 << 20);
        (bounds, storage)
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
        let (bounds, storage) = owners();
        let settlement = contract_model_refusal_settlement(
            3,
            &item(),
            Some(&occurrence()),
            &record,
            &bounds,
            &storage,
        )
        .unwrap_or_else(|_| panic!("an unsupported record settles"));
        let expected = GenerateSettlement::unsupported(
            OutcomeDiagnostic::new(
                Some("unsupported-requested-capability"),
                "unsupported_projection",
                Some(OutcomeLocus::Occurrence {
                    occurrence: occurrence_text(),
                }),
                "the code generator could not lower claim `Small` for target `aot-crate` \
                 into its contract model, so no backend was chosen",
            )
            .with_details(Some(details(occurrence_json()))),
        );
        assert_eq!(settlement, expected);
    }

    /// A package occurrence size bound reached during lowering settles that
    /// item `incomplete` with `resource_exhausted`, naming the limit and
    /// observed size; it is not an internal failure.
    #[test]
    fn failed_record_settles_incomplete_naming_the_limit() {
        let record = ContractFeatureRecordV1::Failed {
            node_id: node(),
            limit_kind: CheckedPackageLimit::Occurrences,
            limit: "65536".into(),
            consumed: "65537".into(),
        };
        let (bounds, storage) = owners();
        let settlement = contract_model_refusal_settlement(
            3,
            &item(),
            Some(&occurrence()),
            &record,
            &bounds,
            &storage,
        )
        .unwrap_or_else(|_| panic!("a failed record settles"));
        assert_eq!(settlement.result(), GenerateItemResult::Incomplete);
        let mut detail = details(occurrence_json());
        detail.insert("limit_kind".to_owned(), json!("occurrences"));
        detail.insert("limit".to_owned(), json!("65536"));
        detail.insert("consumed".to_owned(), json!("65537"));
        let expected = GenerateSettlement::from_diagnostic(
            GenerateTerminal::Incomplete,
            OutcomeDiagnostic::new(
                None,
                "resource_exhausted",
                None,
                "the code generator stopped lowering claim `Small` for target `aot-crate` \
                 at its occurrence limit (65537 over 65536), so no backend was chosen",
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

    use filament_exact::{
        Bounds, Cancel, CancelCause, LimitKind, Stop, StorageBudget, StorageClass,
    };
    use fsl_command::command::{
        GenerateItemResult, GenerateKaniContext, GenerateRequestItem, GenerateTarget,
    };
    use fsl_foundation::BackendId;
    use fsl_foundation::SourceIdentity;
    use fsl_replay_base::limits::spine_limits::SpineLimits;

    use super::*;
    use crate::{build_registry, ProviderManifest};

    #[ix_trace_rs::trace("FSpec-FR-834-AC-6")]
    #[test]
    fn generation_uses_the_backend_routed_for_the_same_packed_request() {
        let fixture = fixture();
        let occurrence = &fixture.occurrence;
        let routes = [Routed {
            request_index: 3,
            candidate: fixture.candidate,
            kind: cg::BackendKind::Kani,
        }];
        let Ok(routed) = selected_route(&routes, 3, "kani", occurrence, occurrence) else {
            panic!("the exact negotiated route is preserved");
        };
        assert!(std::ptr::eq(routed, &routes[0]));
        for (position, backend) in [(2, "kani"), (3, "other-kani")] {
            assert!(matches!(
                selected_route(&routes, position, backend, occurrence, occurrence),
                Err(GenerateInvariant::SelectedBackendRouteMismatch)
            ));
        }
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 1 << 20);
        let changed_origin = filament_exact::Origin::construct(
            filament_exact::Role::construct("expression".into(), &bounds, &storage).unwrap(),
            u64::MAX,
            &bounds,
            &storage,
        )
        .unwrap();
        let changed = OccurrenceKey::new(occurrence.node().clone(), changed_origin);
        assert!(matches!(
            selected_route(&routes, 3, "kani", occurrence, &changed),
            Err(GenerateInvariant::SelectedClaimOccurrenceMismatch)
        ));
    }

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
        let registry =
            build_registry(std::slice::from_ref(&provider)).expect("the Kani registry admits");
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
        let (bounds, storage) = (
            Bounds::new(
                fsl_foundation::setting::default_value_limits(),
                Cancel::new(),
            ),
            StorageBudget::new(StorageClass::Workspace, 1_000_000),
        );
        let items = driven
            .request_items
            .iter()
            .map(|item| {
                RequirementItem::from_parts(
                    item.parts(&bounds, &storage)
                        .expect("the request item copies within test owners"),
                    item.candidates().clone(),
                )
            })
            .collect::<Vec<_>>();
        let partition = ExportPartition {
            bound_indices: vec![0],
            item_refusals: Vec::new(),
        };
        let requirements = driven.package().package().checker_record().requirements();
        let lowered = crate::drive::lower_driver_request(
            &checked,
            &items,
            &partition,
            requirements,
            &bounds,
            &storage,
        )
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
        bounds: &Bounds,
        storage: &StorageBudget,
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
                unwind: cg::kani::abi::KaniUnwind::Explicit(1),
                requirement_records: &fixture.lowered.records,
            }),
            proof_jobs: &[],
        };
        let mut generation = cg::GenerationContext::new(bounds.clone(), storage.clone());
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
        // FSL's outcome schema closes a generate diagnostic's details.
        assert!(!rendered.contains("typed_stop"), "{rendered}");
        assert!(rendered.contains("\"reason\""), "{rendered}");
        assert!(
            rendered.contains("inc"),
            "the selected claim is retained: {rendered}"
        );
        assert!(rendered.contains("request_index"), "{rendered}");
    }

    #[test]
    fn callback_maps_a_real_generation_value_bound_denial_at_the_selected_claim() {
        let fixture = fixture();
        let full_bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let full_storage = StorageBudget::new(StorageClass::Workspace, 1_000_000);
        let successful = call_codegen(
            &fixture,
            &full_bounds,
            &full_storage,
            &fixture.lowered.positions,
        )
        .expect("the funded baseline call succeeds");
        assert_eq!(successful.items.len(), 1);
        let mut short_limits = fsl_foundation::setting::default_value_limits();
        short_limits.value_occurrences = 1;
        let short_bounds = Bounds::new(short_limits, Cancel::new());
        let short_storage = StorageBudget::new(StorageClass::Workspace, 1_000_000);
        let error = call_codegen(
            &fixture,
            &short_bounds,
            &short_storage,
            &fixture.lowered.positions,
        )
        .expect_err("the selected value occurrence bound refuses the real call");
        assert!(matches!(
            &error,
            cg::RoutedGenerationError::Kani(cg::KaniObligationError::Stopped(Stop::ValueLimit {
                limit: LimitKind::ValueOccurrences,
                ..
            }))
        ));
        assert_selected_claim_failure(
            &fixture,
            error,
            GenerateItemResult::Incomplete,
            "resource_exhausted",
        );
    }

    #[test]
    fn a_package_item_stop_record_settles_incomplete_with_its_catalog_code() {
        use fsl_foundation::stop_record::StopRecord;
        let fixture = fixture();
        let limit = StopRecord::search_limit("expansion.max_candidates", 4, 9);
        let interrupted = StopRecord::interruption(CancelCause::Requested);
        for (record, code) in [(limit, "stage_limit_exceeded"), (interrupted, "cancelled")] {
            let settlement = package_item_stopped_settlement(
                GeneratePackageItemError::Stopped(record),
                0,
                &fixture.request,
            );
            assert_eq!(settlement.result(), GenerateItemResult::Incomplete);
            let rendered = format!("{settlement:?}");
            assert!(rendered.contains(code), "{rendered}");
        }
    }

    #[test]
    fn callback_maps_cancelled_owner_at_a_real_generation_call() {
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
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 1_000_000);
        let error = call_codegen(&fixture, &bounds, &storage, &fixture.lowered.positions)
            .expect_err("the callback's real CG call observes cancellation");
        assert!(matches!(
            &error,
            cg::RoutedGenerationError::Kani(cg::KaniObligationError::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested
            }))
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
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 1_000_000);
        let error = call_codegen(&fixture, &bounds, &storage, &positions)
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

fn prepare_codegen_inputs(
    checked: &CheckedPackageV2,
    selected_items: &[Option<RequirementItem>],
    request_indexes: &[usize],
    requirement_map: Option<&RequirementMap>,
    package_projection: Option<&GeneratePackageInputs>,
    function_claims: &BTreeMap<usize, Option<CheckedNodeId>>,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<(Vec<RequirementItem>, ExportPartition, LoweredDriverRequest), GenerateSettlement> {
    let mut packed_items = Vec::with_capacity(request_indexes.len());
    for (packed_index, request_index) in request_indexes.iter().enumerate() {
        let Some(selected) = selected_items[*request_index].as_ref() else {
            return Err(internal_generate_settlement(
                GenerateInvariant::SelectedRequestIndexLost,
            ));
        };
        let mut parts = selected
            .parts(bounds, storage)
            .map_err(|stop| driver_refusal_settlement(DriverRefusal::LoweringStopped(stop)))?;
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
    let mut lowered = if let Some(requirement_map) = requirement_map {
        lower_driver_request(
            checked,
            &packed_items,
            &partition,
            requirement_map,
            bounds,
            storage,
        )
    } else {
        let Some(package) = package_projection else {
            return Err(internal_generate_settlement(
                GenerateInvariant::CheckedPackageLostAdmittedInputs,
            ));
        };
        lower_driver_request_with(checked, &packed_items, &partition, bounds, storage, || {
            project_package_requirements(
                checked,
                &packed_items,
                &partition,
                &package.requirement_rows(bounds, storage),
            )
        })
    }
    .map_err(driver_refusal_settlement)?;
    let selections = lowered
        .positions
        .iter_mut()
        .filter_map(|position| match position {
            cg::ContractRequestPosition::DriverItem {
                result_selection, ..
            } => Some(result_selection),
            cg::ContractRequestPosition::Excluded { .. }
            | cg::ContractRequestPosition::ContextRoot { .. } => None,
        });
    for (packed_index, (request_index, selection)) in
        request_indexes.iter().zip(selections).enumerate()
    {
        let Some(declaration) = function_claims.get(request_index) else {
            continue;
        };
        *selection = cg::ContractDriverResultSelection::NotApplicable;
        lowered.result_selections[packed_index] = cg::ContractDriverResultSelection::NotApplicable;
        if declaration.is_some() && lowered.requirements[packed_index].is_none() {
            let item = &packed_items[packed_index];
            let occurrence = contract_occurrence(checked, item.occurrence(), packed_index)
                .map_err(driver_refusal_settlement)?;
            let result_bound = resolve_checked_node(
                checked_node_keys(checked),
                item.result_bound(),
                packed_index,
            )
            .map_err(driver_refusal_settlement)?
            .clone();
            lowered.requirements[packed_index] = Some(cg::RoutedRequirement {
                occurrence: cg::RequirementOccurrence::from(&occurrence),
                result_bound,
                conversion_context: None,
                path_condition: Vec::new(),
            });
        }
    }
    Ok((packed_items, partition, lowered))
}

#[implements("FSpec-FR-834-AC-28", "FSpec-FR-834-AC-29", "FSpec-FR-834-AC-31")]
fn generate_runtime_monitor(
    prepared: &GeneratePreparedState,
    request_index: usize,
    item: &GenerateRequestItem,
    claim: &GenerateClaimContext,
) -> GenerateExecution {
    if item.backend.is_some() {
        return GenerateExecution {
            settlement: invalid_monitor_backend_settlement(request_index, item),
            artifacts: Vec::new(),
        };
    }
    let node_id = match resolve_checked_node(
        checked_node_keys(&prepared.checked),
        claim.occurrence().node(),
        request_index,
    ) {
        Ok(node_id) => node_id.clone(),
        Err(_) => {
            return internal_generate_execution(
                GenerateInvariant::SelectedRequirementNodeAbsentStrictPackage,
            );
        }
    };
    let Some(digest) = prepared.monitor_digest.as_deref() else {
        return internal_generate_execution(GenerateInvariant::FslStageFault(
            "a selected runtime monitor has no checked-package digest".to_owned(),
        ));
    };
    let bytes = match crate::monitor::emit::emit(
        &prepared.checked,
        &node_id,
        &item.claim,
        digest,
        &prepared.bounds,
        &prepared.storage,
    ) {
        Ok(bytes) => bytes,
        Err(crate::monitor::emit::EmitError::Unsupported(message)) => {
            let message = format!(
                "the code generator cannot emit claim `{}` for target `runtime-monitor` because it uses {message}",
                item.claim
            );
            return GenerateExecution {
                settlement: selected_unsupported_diagnostic(
                    request_index,
                    item,
                    claim,
                    "runtime-monitor",
                    &message,
                    &prepared.bounds,
                    &prepared.storage,
                )
                .map(GenerateSettlement::unsupported)
                .unwrap_or_else(|stop| {
                    driver_refusal_settlement(DriverRefusal::LoweringStopped(stop))
                }),
                artifacts: Vec::new(),
            };
        }
        Err(crate::monitor::emit::EmitError::Stopped(stop)) => {
            return caller_generation_refusal(
                request_index,
                item,
                claim.occurrence(),
                DriverRefusal::LoweringStopped(stop),
            );
        }
    };
    let source_map = match GenerateSourceMapEntry::whole_artifact(
        claim.occurrence(),
        bytes.len(),
        &prepared.bounds,
        &prepared.storage,
    ) {
        Ok(entry) => vec![entry],
        Err(stop) => {
            return caller_generation_refusal(
                request_index,
                item,
                claim.occurrence(),
                DriverRefusal::LoweringStopped(stop),
            );
        }
    };
    GenerateExecution {
        settlement: GenerateSettlement::generated("runtime-monitor"),
        artifacts: vec![GenerateArtifact {
            kind: "runtime-monitor".to_owned(),
            identity: format!("runtime-monitor-{request_index}.rs"),
            bytes,
            source_map,
        }],
    }
}
