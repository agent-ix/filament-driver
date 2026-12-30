// SPDX-License-Identifier: AGPL-3.0-or-later
//! The driver's negotiation of `analyze` items (FSL FR-281 "Negotiated
//! items", FR-620 "Resolving items", FSpec FR-711).
//!
//! FSL's `analyze` never negotiates: the caller settles each resolved item
//! from the candidate set FSL computed over its registry. [`AnalyzeNegotiation`]
//! is that caller-side settlement. It holds the FR-331 manifest of FSL's
//! linked engines and settles every item through CG's one item entry,
//! `negotiate_item`, then reads CG's disposition back as the disposition and
//! diagnostic FSL takes. It applies no candidate rule of its own and never
//! chooses among several candidates.

use filament_checked::model::capability::Capability;
use filament_contract_codegen as cg;
use filament_semantic_value::catalog::CatalogCode;
use fsl_analyze::analyze::document::Negotiate;
use fsl_analyze::analyze::{ClaimItem, DispositionDiagnostic, ItemForm, Payload};
use fsl_foundation::BackendId;
use fsl_route::routing::RouteDisposition;
use fsl_route::CandidateOutcome;

use crate::DriverRefusal;
use ix_trace_rs::implements;

/// Run native analysis through Driver's authoritative item negotiation.
/// Both the user-facing analysis path and the qualification host call this
/// operation with the engines admitted for their run.
///
/// # Errors
/// Returns the original FSL command error with its admitted sources.
#[implements("FSL-FR-567-AC-9", "FSL-FR-567-AC-12")]
pub fn analyze(
    path: &std::path::Path,
    limits: fsl_command::command::RunLimits,
    caller: &fsl_command::command::CommandLimits,
    negotiation: &mut AnalyzeNegotiation,
    engines: Vec<fsl_analyze::analyze::Engine>,
    options: &fsl_analyze::provider::ProviderOptions,
    cancel: &filament_exact::Cancel,
    route_observer: Option<fsl_command::command::AnalyzeRouteObserver<'_>>,
) -> Result<fsl_command::command::RunResult, Box<fsl_command::command::RunError>> {
    match route_observer {
        Some(observer) => fsl_command::command::with_analyze_execution(
            path,
            limits,
            caller,
            negotiation,
            engines,
            options,
            cancel,
            |execution| execution.execute_observing_routes_and_phases(observer, &|_| {}),
        )?,
        None => fsl_command::command::analyze_with_providers_and_limits(
            path,
            limits,
            caller,
            negotiation,
            engines,
            options,
            cancel,
        ),
    }
}

/// The settlement the driver gives each `analyze` item: CG's `negotiate_item`
/// over the manifest of FSL's linked engines.
#[derive(Clone, Debug)]
pub struct AnalyzeNegotiation {
    manifest: Vec<cg::NegotiationDescriptor>,
}

impl AnalyzeNegotiation {
    /// The negotiation over the manifest of the engines FSL's `analyze` runs.
    ///
    /// # Errors
    ///
    /// The registry's refusal of an engine's own manifest.
    #[implements("FR-002-AC-40")]
    pub fn fsl() -> Result<Self, DriverRefusal> {
        let linked = crate::linked_set()?;
        Ok(Self {
            manifest: linked
                .engines()
                .registrations()
                .map(manifest_entry)
                .collect(),
        })
    }

    /// The negotiation over the manifest of FSL's engines and the caller's
    /// configured providers, `descriptors` their admitted descriptors:
    /// the same registry FSL builds when the
    /// engines of [`run_engines`] are handed to `analyze_with_providers`.
    ///
    /// # Errors
    ///
    /// The registry's refusal of an engine's own manifest.
    pub fn with_providers<'a>(
        descriptors: impl IntoIterator<Item = &'a fsl_route::BackendDescriptor>,
    ) -> Result<Self, DriverRefusal> {
        let mut negotiation = Self::fsl()?;
        negotiation
            .manifest
            .extend(descriptors.into_iter().map(manifest_entry));
        Ok(negotiation)
    }

    /// The FR-331 manifest the negotiation settles over.
    pub fn manifest(&self) -> &[cg::NegotiationDescriptor] {
        &self.manifest
    }
}

/// The engines a run hands to FSL beside its own: the reference hybrid
/// engine, then `providers`. FSL registers them after the engines it links,
/// so its registry equals the manifest of [`AnalyzeNegotiation::fsl`] and
/// [`AnalyzeNegotiation::with_providers`].
///
/// # Errors
///
/// The registry's refusal of the hybrid engine's own manifest.
#[implements("FR-002-AC-40")]
pub fn run_engines(
    providers: Vec<fsl_analyze::analyze::Engine>,
) -> Result<Vec<fsl_analyze::analyze::Engine>, DriverRefusal> {
    let mut engines = vec![crate::linked_set()?.hybrid_engine()];
    engines.extend(providers);
    Ok(engines)
}

impl Negotiate for AnalyzeNegotiation {
    fn negotiate(
        &mut self,
        item: &ClaimItem,
        candidates: &CandidateOutcome,
        bounds: &filament_exact::Bounds,
        storage: &filament_exact::StorageBudget,
        cancel: &filament_exact::Cancel,
    ) -> Result<(RouteDisposition, Option<DispositionDiagnostic>), filament_exact::Stop> {
        settle(&self.manifest, item, candidates, bounds, storage, cancel)
    }
}

/// CG's manifest entry for one linked engine's registration.
fn manifest_entry(descriptor: &fsl_route::BackendDescriptor) -> cg::NegotiationDescriptor {
    descriptor.clone().into()
}

fn cg_fairness(kind: filament_semantic_value::fairness::FairnessKind) -> cg::FairnessKind {
    match kind {
        filament_semantic_value::fairness::FairnessKind::Weak => cg::FairnessKind::Weak,
        filament_semantic_value::fairness::FairnessKind::Strong => cg::FairnessKind::Strong,
    }
}

fn cg_reduction(kind: fsl_foundation::ReductionKind) -> cg::Reduction {
    match kind {
        fsl_foundation::ReductionKind::Symmetry => cg::Reduction::Symmetry,
        fsl_foundation::ReductionKind::PartialOrder => cg::Reduction::PartialOrder,
        fsl_foundation::ReductionKind::StateConstraint => cg::Reduction::Constraint,
    }
}

/// The request item CG settles for `item` over the candidates FSL computed.
fn request_item(
    item: &ClaimItem,
    candidates: &CandidateOutcome,
    bounds_owner: &filament_exact::Bounds,
    storage_owner: &filament_exact::StorageBudget,
    cancel: &filament_exact::Cancel,
) -> Result<cg::RequestItem, filament_exact::Stop> {
    if cancel.poll() {
        if let Some(cause) = cancel.cause() {
            return Err(filament_exact::Stop::Cancelled { cause });
        }
    }
    let (extent, finite_bound_available) = match item.extent {
        fsl_route::request::ExtentClassification::Bounded => (cg::Mode::Bounded, false),
        fsl_route::request::ExtentClassification::Unbounded {
            finite_bound_available,
        } => (cg::Mode::Unbounded, finite_bound_available),
    };
    let mut requirements = cg::ItemRequirements::default();
    let mut bounds = Vec::new();
    match &item.form {
        Some(ItemForm::Temporal(temporal)) => {
            bounds.extend(
                temporal
                    .proof_bounds
                    .iter()
                    .map(|bound| bound.checked_copy(bounds_owner, storage_owner))
                    .collect::<Result<Vec<_>, _>>()?,
            );
            requirements.fairness = temporal
                .fairness
                .iter()
                .map(|constraint| cg_fairness(constraint.kind()))
                .collect();
            requirements.reductions = temporal
                .reductions
                .selected()
                .into_iter()
                .map(cg_reduction)
                .collect();
        }
        Some(ItemForm::Hybrid(hybrid)) => {
            bounds.extend(
                hybrid
                    .proof_bounds
                    .iter()
                    .map(|bound| bound.checked_copy(bounds_owner, storage_owner))
                    .collect::<Result<Vec<_>, _>>()?,
            );
            requirements.hybrid_dynamics = true;
        }
        Some(ItemForm::Composition(_)) => {
            // Derived premise slots remain FSL's provider request data; the
            // common capability, extent and candidate projection applies.
        }
        Some(ItemForm::FiniteHyper(_)) => {
            // The checked clause's bound limits its trace population, which
            // FSL evaluates with ItemOptions::traces. It is not a substituted
            // proof-domain bound or an additional CG manifest requirement.
            // Kind, extent and candidates still use the common projection.
        }
        Some(ItemForm::Probabilistic(probabilistic)) => {
            requirements.evidence = Some(cg::RequestedEvidence::Known(probabilistic.evidence));
        }
        None => {}
    }
    let (named_backend, candidates) = match candidates {
        CandidateOutcome::Candidates(set) => (
            set.requested_backend().map(|id| id.as_str().to_owned()),
            cg::Candidates::Set(set.candidates().to_vec()),
        ),
        CandidateOutcome::UnknownBackend(id) => (
            Some(id.as_str().to_owned()),
            cg::Candidates::UnknownBackend(id.as_str().to_owned()),
        ),
    };
    Ok(cg::RequestItem {
        kind: cg::CapabilityKind::from_label(fsl_semantics_check::check::capability_wire(
            item.kind,
        ))
        .map_or_else(
            || {
                cg::RequestedKind::Unknown(
                    fsl_semantics_check::check::capability_wire(item.kind).to_owned(),
                )
            },
            cg::RequestedKind::Known,
        ),
        extent: Some(cg::ExtentClassification {
            extent,
            finite_bound_available,
            domains: Vec::new(),
            bounds,
        }),
        named_backend,
        candidates,
        kani_input: None,
        requirements,
    })
}

/// The settlement of `item` over `candidates` through CG's item entry.
fn settle(
    manifest: &[cg::NegotiationDescriptor],
    item: &ClaimItem,
    candidates: &CandidateOutcome,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
    cancel: &filament_exact::Cancel,
) -> Result<(RouteDisposition, Option<DispositionDiagnostic>), filament_exact::Stop> {
    let request = request_item(item, candidates, bounds, storage, cancel)?;
    let mut generation =
        cg::kani::generate::context::GenerationContext::new(bounds.clone(), storage.clone());
    Ok(
        match cg::negotiate_item(&mut generation, manifest, &request) {
            Ok(disposition) => read_back(manifest, item, &request, disposition),
            Err(_) => (
                RouteDisposition::InvalidRequest,
                Some(inconsistent(&request)),
            ),
        },
    )
}

fn inconsistent(request: &cg::RequestItem) -> DispositionDiagnostic {
    DispositionDiagnostic {
        code: CatalogCode::new("invalid_capability", "inconsistent-candidates"),
        payload: request
            .named_backend
            .as_deref()
            .map_or(Payload::None, |id| Payload::Backend(BackendId::new(id))),
    }
}

/// CG's disposition as the disposition and diagnostic FSL takes.
fn read_back(
    manifest: &[cg::NegotiationDescriptor],
    item: &ClaimItem,
    request: &cg::RequestItem,
    disposition: cg::SettlementDisposition,
) -> (RouteDisposition, Option<DispositionDiagnostic>) {
    let diagnostic = diagnostic_for_codegen_settlement(manifest, item.kind, request, &disposition);
    (disposition.into(), diagnostic)
}

/// Project Codegen-only settlement causes into the FSL diagnostic vocabulary.
/// The disposition conversion lives beside Codegen's richer type.
#[implements("FSpec-FR-290-AC-14")]
pub(crate) fn diagnostic_for_codegen_settlement(
    manifest: &[cg::NegotiationDescriptor],
    kind: Capability,
    request: &cg::RequestItem,
    disposition: &cg::SettlementDisposition,
) -> Option<DispositionDiagnostic> {
    match disposition {
        cg::SettlementDisposition::Supported { .. } => None,
        // FSpec FR-290-AC-14: a `requires-bound` disposition is written with
        // `requires_bound`/`requires-bound`; `unbounded-extent` is only the
        // extent with no finite bound (FSpec FR-290 advertised-mode table).
        cg::SettlementDisposition::RequiresBound { .. } => Some(DispositionDiagnostic::new(
            CatalogCode::new("requires_bound", "requires-bound"),
        )),
        cg::SettlementDisposition::Unsupported { cause }
        | cg::SettlementDisposition::InvalidRequest { cause } => {
            Some(cause_diagnostic_for_kind(manifest, kind, request, cause))
        }
    }
}

/// The `unbounded-extent` diagnostic: the kind, the candidate and the modes
/// its manifest advertises for the kind.
#[implements("FSpec-FR-290-AC-14")]
fn unbounded(
    manifest: &[cg::NegotiationDescriptor],
    kind: Capability,
    backend: &str,
) -> DispositionDiagnostic {
    let modes = cg::CapabilityKind::from_label(fsl_semantics_check::check::capability_wire(kind))
        .and_then(|kind| {
            manifest
                .iter()
                .find(|entry| entry.identity() == backend)
                .map(|entry| {
                    entry
                        .backend
                        .advertises()
                        .filter(|(advertised, _)| {
                            fsl_semantics_check::check::capability_wire(*advertised) == kind.label()
                        })
                        .map(|(_, mode)| mode)
                        .collect()
                })
        })
        .unwrap_or_default();
    DispositionDiagnostic {
        code: CatalogCode::new("unsupported_projection", "unbounded-extent"),
        payload: Payload::Unbounded {
            kind,
            candidate: BackendId::new(backend.to_owned()),
            modes,
            bound: None,
            // FSL emits None when an unbounded operation contract root has no name; Driver has only Codegen's disposition here, preserving its existing omitted integer_bound.
            operation_contract_bound: None,
        },
    }
}

#[implements("FSpec-FR-290-AC-14")]
fn cause_diagnostic_for_kind(
    manifest: &[cg::NegotiationDescriptor],
    kind: Capability,
    request: &cg::RequestItem,
    cause: &cg::Cause,
) -> DispositionDiagnostic {
    let unsupported = |cause| DispositionDiagnostic {
        code: CatalogCode::new("unsupported_projection", cause),
        payload: Payload::Kind(kind),
    };
    let invalid = |cause| DispositionDiagnostic::new(CatalogCode::new("invalid_capability", cause));
    match cause {
        cg::Cause::UnknownBackend { backend } => DispositionDiagnostic {
            code: CatalogCode::new("invalid_capability", "unknown-backend"),
            payload: Payload::Backend(BackendId::new(backend.clone())),
        },
        cg::Cause::AmbiguousBackend { .. } => invalid("ambiguous-backend"),
        cg::Cause::InconsistentCandidates { .. } | cg::Cause::KaniFormInvalid { .. } => {
            inconsistent(request)
        }
        cg::Cause::AbsentKind => invalid("absent-kind"),
        cg::Cause::UnknownKind { .. } => invalid("unknown-kind"),
        cg::Cause::AbsentExtent => invalid("absent-extent"),
        cg::Cause::AbsentEvidenceKind => invalid("absent-evidence-kind"),
        cg::Cause::UnknownEvidenceKind { .. } => invalid("unknown-evidence-kind"),
        cg::Cause::UnboundedExtent { backend, .. } => unbounded(manifest, kind, backend),
        cg::Cause::UnsupportedRequestedCapability { .. }
        | cg::Cause::UnsupportedRequirement { .. }
        | cg::Cause::UnsupportedDomain { .. }
        | cg::Cause::UnsupportedKaniForm { .. }
        | cg::Cause::KaniFormRefused { .. }
        | cg::Cause::KaniStateFrameRefused { .. } => {
            unsupported("unsupported-requested-capability")
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod tests {
    use std::collections::BTreeSet;

    use filament_exact::{
        Bounds, Cancel, CancelCause, NodeKey, Origin, PathSegment, Role, Stop, StorageBudget,
        StorageClass,
    };
    use filament_semantic_value::provenance::OccurrenceKey;
    use fsl_foundation::bound::DomainKind;
    use fsl_foundation::RequestIndex;
    use fsl_route::request::ExtentClassification;
    use fsl_route::{BackendDescriptor, Candidate, Mode, ProviderOrigin, Registry};
    use ix_trace_rs::trace;

    use super::*;
    use fsl_analyze::analyze::Engines;

    const KIND: Capability = Capability::TemporalSatisfaction;

    fn occurrence(package: &str, node_name: &str, role_name: &str) -> OccurrenceKey {
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 4096);
        let node = NodeKey::construct(
            package.to_owned(),
            vec![PathSegment::Text(node_name.to_owned())],
            0,
            &bounds,
            &storage,
        )
        .expect("the bounded fixture node is admitted");
        let role = Role::construct(role_name.to_owned(), &bounds, &storage)
            .expect("the bounded fixture role is admitted");
        let origin =
            Origin::construct(role, 0, &bounds, &storage).expect("the fixture origin is admitted");
        OccurrenceKey::new(node, origin)
    }

    fn descriptor(id: &str, modes: &[Mode]) -> BackendDescriptor {
        BackendDescriptor::new(
            Candidate::new(BackendId::new(id)),
            ProviderOrigin::Linked,
            fsl_route::ProviderParty::FirstParty,
            modes.iter().map(|mode| (KIND, *mode)),
            modes
                .contains(&Mode::Bounded)
                .then(|| BTreeSet::from([DomainKind::Collection])),
            None,
        )
        .expect("a descriptor with domains for a bounded mode")
    }

    /// A registry and its CG manifest holding one engine per `(id, modes)`.
    fn world(engines: &[(&str, &[Mode])]) -> (Registry, AnalyzeNegotiation) {
        let mut registry = Registry::new();
        for (id, modes) in engines {
            registry
                .register(descriptor(id, modes))
                .expect("a new identity");
        }
        let manifest = registry.descriptors().map(manifest_entry).collect();
        (registry, AnalyzeNegotiation { manifest })
    }

    fn item(extent: ExtentClassification, backend: Option<&str>) -> ClaimItem {
        ClaimItem {
            request_index: RequestIndex::new(0),
            claim: occurrence("test", "claim", "claim"),
            kind: KIND,
            extent,
            backend: backend.map(BackendId::new),
            candidates: Vec::new(),
            options: fsl_analyze::analyze::ItemOptions::default(),
            form: None,
        }
    }

    fn with_owner<R>(run: impl FnOnce(&Bounds, &StorageBudget, &Cancel) -> R) -> R {
        let cancel = Cancel::new();
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 4096);
        run(&bounds, &storage, &cancel)
    }

    fn settle_over(
        registry: &Registry,
        negotiation: &mut AnalyzeNegotiation,
        item: &ClaimItem,
    ) -> (RouteDisposition, Option<DispositionDiagnostic>) {
        let outcome = registry.candidates(KIND, item.backend.as_ref());
        with_owner(|bounds, storage, cancel| {
            negotiation
                .negotiate(item, &outcome, bounds, storage, cancel)
                .expect("the test owner admits the request")
        })
    }

    #[test]
    #[trace("FR-004-AC-12", "FR-025-AC-8")]
    fn negotiation_returns_the_original_owner_stop() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Bounded])]);
        let item = item(ExtentClassification::Bounded, None);
        let candidates = registry.candidates(KIND, None);
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 4096);

        let result = negotiation.negotiate(&item, &candidates, &bounds, &storage, &cancel);

        assert!(matches!(
            result,
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        ));
    }

    fn code(diagnostic: Option<&DispositionDiagnostic>) -> (&str, &str) {
        let diagnostic = diagnostic.expect("a diagnostic");
        (diagnostic.code.code(), diagnostic.code.cause())
    }

    const UNBOUNDED_BOUNDABLE: ExtentClassification = ExtentClassification::Unbounded {
        finite_bound_available: true,
    };
    const UNBOUNDED_UNBOUNDABLE: ExtentClassification = ExtentClassification::Unbounded {
        finite_bound_available: false,
    };

    /// FR-022-AC-8: an engine advertising both modes serves a bounded and an
    /// unbounded item, `supported` on it with no diagnostic.
    #[trace("TC-1741", "FSpec-FR-711-AC-1")]
    #[test]
    fn a_both_mode_engine_serves_each_extent() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Bounded, Mode::Unbounded])]);
        for extent in [ExtentClassification::Bounded, UNBOUNDED_BOUNDABLE] {
            let (disposition, diagnostic) =
                settle_over(&registry, &mut negotiation, &item(extent, None));
            assert_eq!(
                disposition,
                RouteDisposition::Supported(Candidate::new(BackendId::new("en-1")))
            );
            assert!(diagnostic.is_none());
        }
    }

    /// FSpec FR-290 extent row: an unbounded extent on a bounded-only engine
    /// with a finite bound available is `requires-bound`.
    #[trace("TC-1741", "FSpec-FR-711-AC-2", "FSpec-FR-290-AC-14")]
    #[test]
    fn an_unbounded_extent_with_a_bound_available_requires_a_bound() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Bounded])]);
        let (disposition, diagnostic) = settle_over(
            &registry,
            &mut negotiation,
            &item(UNBOUNDED_BOUNDABLE, None),
        );
        assert_eq!(disposition, RouteDisposition::RequiresBound);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("requires_bound", "requires-bound")
        );
        assert_eq!(diagnostic.map(|d| d.payload), Some(Payload::None));
    }

    /// FSpec FR-290 extent row: an unbounded extent on a bounded-only engine
    /// with no finite bound is `unsupported` `unbounded-extent`.
    #[trace("TC-1741", "FSpec-FR-711-AC-2")]
    #[test]
    fn an_unbounded_extent_with_no_bound_is_unsupported() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Bounded])]);
        let (disposition, diagnostic) = settle_over(
            &registry,
            &mut negotiation,
            &item(UNBOUNDED_UNBOUNDABLE, None),
        );
        assert_eq!(disposition, RouteDisposition::Unsupported);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("unsupported_projection", "unbounded-extent")
        );
    }

    /// FSpec FR-290 extent row: a bounded extent on a bounded-only engine is
    /// `supported`.
    #[trace("TC-1741", "FSpec-FR-711-AC-2")]
    #[test]
    fn a_bounded_extent_on_a_bounded_engine_is_supported() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Bounded])]);
        let (disposition, diagnostic) = settle_over(
            &registry,
            &mut negotiation,
            &item(ExtentClassification::Bounded, None),
        );
        assert_eq!(
            disposition,
            RouteDisposition::Supported(Candidate::new(BackendId::new("en-1")))
        );
        assert!(diagnostic.is_none());
    }

    /// FSpec FR-290 extent row: an unbounded extent on an unbounded-only
    /// engine is `supported`; a bounded extent on it is `unsupported`
    /// `unsupported-requested-capability` naming the item's kind.
    #[trace("TC-1741", "FSpec-FR-711-AC-2")]
    #[test]
    fn an_unbounded_only_engine_settles_each_extent_by_the_mode_table() {
        let (registry, mut negotiation) = world(&[("en-1", &[Mode::Unbounded])]);
        let (disposition, _) = settle_over(
            &registry,
            &mut negotiation,
            &item(UNBOUNDED_UNBOUNDABLE, None),
        );
        assert_eq!(
            disposition,
            RouteDisposition::Supported(Candidate::new(BackendId::new("en-1")))
        );
        let (disposition, diagnostic) = settle_over(
            &registry,
            &mut negotiation,
            &item(ExtentClassification::Bounded, None),
        );
        assert_eq!(disposition, RouteDisposition::Unsupported);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("unsupported_projection", "unsupported-requested-capability")
        );
        assert_eq!(diagnostic.map(|d| d.payload), Some(Payload::Kind(KIND)));
    }

    /// FR-022-AC-8: the candidate rows. No candidate is `unsupported` naming
    /// the kind; several candidates are ambiguous with no named backend and
    /// inconsistent with one; an unregistered named backend is
    /// `unknown-backend`.
    #[trace("TC-1741", "FSpec-FR-711-AC-1")]
    #[test]
    fn the_candidate_rows_settle_as_the_table_states() {
        let (empty, mut none) = world(&[]);
        let extent = ExtentClassification::Bounded;
        let (disposition, diagnostic) = settle_over(&empty, &mut none, &item(extent, None));
        assert_eq!(disposition, RouteDisposition::Unsupported);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("unsupported_projection", "unsupported-requested-capability")
        );
        assert_eq!(diagnostic.map(|d| d.payload), Some(Payload::Kind(KIND)));

        let both = [Mode::Bounded, Mode::Unbounded];
        let (registry, mut negotiation) = world(&[("en-1", &both), ("en-9", &both)]);
        let (disposition, diagnostic) =
            settle_over(&registry, &mut negotiation, &item(extent, None));
        assert_eq!(disposition, RouteDisposition::InvalidRequest);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("invalid_capability", "ambiguous-backend")
        );

        let missing = BackendId::new("no-such-backend");
        let (disposition, diagnostic) = settle_over(
            &registry,
            &mut negotiation,
            &item(extent, Some("no-such-backend")),
        );
        assert_eq!(disposition, RouteDisposition::InvalidRequest);
        assert_eq!(
            code(diagnostic.as_ref()),
            ("invalid_capability", "unknown-backend")
        );
        assert_eq!(
            diagnostic.map(|d| d.payload),
            Some(Payload::Backend(missing))
        );

        let (disposition, diagnostic) =
            settle_over(&registry, &mut negotiation, &item(extent, Some("en-9")));
        assert_eq!(
            disposition,
            RouteDisposition::Supported(Candidate::new(BackendId::new("en-9")))
        );
        assert!(diagnostic.is_none());
    }

    /// FSpec FR-711-AC-5: for the real engines' manifest and each extent, the
    /// driver's disposition equals the one CG's item entry returns for the
    /// same manifest and request item.
    #[trace("TC-1741", "FSpec-FR-711-AC-5")]
    #[test]
    fn analyze_dispositions_equal_the_item_entrys() {
        let mut negotiation = AnalyzeNegotiation::fsl().expect("the engines register");
        let mut run = Engines::fsl().expect("engines");
        for engine in run_engines(Vec::new()).expect("the hybrid engine registers") {
            run.with(engine).expect("a new backend");
        }
        let run_ids: Vec<&str> = run.registrations().map(|d| d.id().as_str()).collect();
        let manifest_ids: Vec<&str> = negotiation
            .manifest()
            .iter()
            .map(cg::NegotiationDescriptor::identity)
            .collect();
        assert_eq!(
            run_ids, manifest_ids,
            "the manifest names the backends of the registry a run builds"
        );
        let mut registry = Registry::new();
        for descriptor in run.registrations() {
            registry
                .register(descriptor.clone())
                .expect("a new identity");
        }
        let kinds = [
            Capability::TemporalSatisfaction,
            Capability::ValueValidity,
            Capability::OperationContract,
            Capability::ProbabilisticSatisfaction,
            Capability::Schedulability,
        ];
        let extents = [
            ExtentClassification::Bounded,
            UNBOUNDED_BOUNDABLE,
            UNBOUNDED_UNBOUNDABLE,
        ];
        for kind in kinds {
            for extent in extents {
                for named in [None, Some("en-1"), Some("no-such-backend")] {
                    let cancel = Cancel::new();
                    let bounds = Bounds::new(
                        fsl_foundation::setting::default_value_limits(),
                        cancel.clone(),
                    );
                    let storage = StorageBudget::new(StorageClass::Workspace, 4096);
                    let mut claim = item(extent, named);
                    claim.kind = kind;
                    let outcome = registry.candidates(kind, claim.backend.as_ref());
                    let (disposition, _) = negotiation
                        .negotiate(&claim, &outcome, &bounds, &storage, &cancel)
                        .expect("the test owner admits the request");
                    let mut generation = cg::kani::generate::context::GenerationContext::new(
                        bounds.clone(),
                        storage.clone(),
                    );
                    let entry = cg::negotiate_item(
                        &mut generation,
                        negotiation.manifest(),
                        &request_item(&claim, &outcome, &bounds, &storage, &cancel)
                            .expect("the test owner admits the proof bounds"),
                    )
                    .expect("no Kani form is read");
                    let expected: RouteDisposition = entry.into();
                    assert_eq!(disposition, expected, "{kind:?} {extent:?} {named:?}");
                }
            }
        }
    }
    fn bounded_singleton(
        finite_bound_available: bool,
    ) -> (RouteDisposition, DispositionDiagnostic) {
        let kind = Capability::TemporalSatisfaction;
        let mut registry = Registry::new();
        registry
            .register(
                fsl_route::BackendDescriptor::new(
                    Candidate::new(BackendId::new("bounded-only")),
                    fsl_route::ProviderOrigin::Linked,
                    fsl_route::ProviderParty::FirstParty,
                    [(kind, fsl_route::Mode::Bounded)],
                    Some(BTreeSet::from([fsl_foundation::bound::DomainKind::Integer])),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        let mut negotiation = AnalyzeNegotiation {
            manifest: registry.descriptors().map(manifest_entry).collect(),
        };
        let item = ClaimItem {
            request_index: fsl_foundation::RequestIndex::new(0),
            claim: occurrence("qualification", "claim", "claim"),
            kind,
            extent: fsl_route::request::ExtentClassification::Unbounded {
                finite_bound_available,
            },
            backend: None,
            candidates: Vec::new(),
            options: fsl_analyze::analyze::ItemOptions::default(),
            form: None,
        };
        let candidates = registry.candidates(kind, None);
        let (disposition, diagnostic) = with_owner(|bounds, storage, cancel| {
            negotiation
                .negotiate(&item, &candidates, bounds, storage, cancel)
                .expect("the test owner admits the request")
        });
        (
            disposition,
            diagnostic.expect("the extent refusal retains its actual diagnostic"),
        )
    }

    #[test]
    #[trace("FSL-FR-350-AC-27", "FSpec-FR-290-AC-14")]
    fn bounded_singleton_with_available_finite_bound_requires_bound() {
        let (disposition, diagnostic) = bounded_singleton(true);
        assert_eq!(disposition, RouteDisposition::RequiresBound);
        assert_eq!(
            diagnostic.code,
            CatalogCode::new("requires_bound", "requires-bound")
        );
        assert_eq!(diagnostic.payload, Payload::None);
    }

    #[test]
    #[trace("FSL-FR-350-AC-27")]
    fn bounded_singleton_without_finite_bound_is_unsupported() {
        let (disposition, diagnostic) = bounded_singleton(false);
        assert_eq!(disposition, RouteDisposition::Unsupported);
        assert_eq!(
            diagnostic.code,
            CatalogCode::new("unsupported_projection", "unbounded-extent")
        );
        assert_eq!(
            diagnostic.payload,
            Payload::Unbounded {
                kind: Capability::TemporalSatisfaction,
                candidate: BackendId::new("bounded-only"),
                modes: vec![fsl_route::Mode::Bounded],
                bound: None,
                operation_contract_bound: None,
            }
        );
    }
}
