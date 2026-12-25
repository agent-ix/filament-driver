// SPDX-License-Identifier: AGPL-3.0-or-later
//! [`drive`]: the driver's steps, in ADR-011 T-13 order.

mod generate_callback;
mod generate_error;
pub use generate_callback::{GenerateDriver, GeneratePreparedState};

use generate_error::{
    internal_generate_execution, internal_generate_settlement, GenerateInvariant,
};

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use filament_checked::model::capability::Capability;
use filament_contract_codegen as cg;
use filament_contract_codegen::{
    BackendKind, ContractItemSettlement, KaniInstallation, KaniScalarNativeRequest,
    RoutedGeneration,
};
use filament_contract_model::{CheckedNodeId, CheckedPackageV2};
use filament_exact::Cancel;
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_command::command::{
    GenerateAdmittedInputs, GenerateArtifact, GenerateClaimContext, GenerateDispositionDiagnostic,
    GenerateExecution, GenerateExecutor, GeneratePackageItemError, GeneratePackageRequirementRows,
    GeneratePreparation, GeneratePrepared, GenerateRegistryEntry, GenerateRequestItem,
    GenerateSelection, GenerateSettlement, GenerateSourceInputs, GenerateSourceMapEntry,
    GenerateTarget, GenerateTerminal,
};
use fsl_foundation::{BackendId, SourceIdentity};
use fsl_package_base::EmittedPackage;
use fsl_package_read::export::ExportRefusal;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
use fsl_replay_base::outcome::OutcomeLocus;
use fsl_replay_spine::spine::{AdmittedModels, BindOutcome, Call, CheckedUnit, ScalarOccurrence};
use fsl_route::request::{items_from_requirements, ExtentClassification, RequirementItem};
use fsl_route::routing::RouteDisposition;
use fsl_route::{Candidate, CandidateOutcome, CandidateSet, EvidenceKind, Registry};
use fsl_semantics_check::check::RequirementMap;
use fsl_semantics_model::model::object_environment::ObjectEnvironment;
use ix_trace_rs::implements;
use serde_json::Value;

use crate::handoff::handoff;
use crate::{
    AdmittedRegistry, DriverFault, DriverRefusal, FslCg, RequirementRecordUnresolvedCause, Upstream,
};

fn invalid_backend_settlement(index: usize, item: &GenerateRequestItem) -> GenerateSettlement {
    let diagnostic = OutcomeDiagnostic::new(
        Some("invalid-backend"),
        "invalid_capability",
        None,
        "the requested backend identity is malformed",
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

fn generic_unsupported_diagnostic(
    index: usize,
    item: &GenerateRequestItem,
    claim: Option<&GenerateClaimContext>,
    message: &str,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OutcomeDiagnostic, filament_exact::Stop> {
    unsupported_diagnostic_at(
        index,
        item,
        claim.map(GenerateClaimContext::occurrence),
        message,
        bounds,
        storage,
    )
}

/// The `unsupported-requested-capability` diagnostic for an item the selected
/// backend `backend` cannot generate: it names that backend, which FR-290 may
/// have chosen without the request naming one (FSpec FR-834-AC-6).
#[implements("FSpec-FR-834-AC-6")]
fn selected_unsupported_diagnostic(
    index: usize,
    item: &GenerateRequestItem,
    claim: &GenerateClaimContext,
    backend: &str,
    message: &str,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OutcomeDiagnostic, filament_exact::Stop> {
    unsupported_diagnostic_naming(
        index,
        item,
        Some(claim.occurrence()),
        Some(backend),
        message,
        bounds,
        storage,
    )
}

/// The `unsupported-requested-capability` diagnostic for an item whose claim
/// occurrence, if any, is `occurrence`; the diagnostic is located there, at
/// the claim's checked node (FSpec FR-834-AC-6).
#[implements("FSpec-FR-834-AC-6")]
fn unsupported_diagnostic_at(
    index: usize,
    item: &GenerateRequestItem,
    occurrence: Option<&OccurrenceKey>,
    message: &str,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OutcomeDiagnostic, filament_exact::Stop> {
    unsupported_diagnostic_naming(
        index,
        item,
        occurrence,
        item.backend.as_deref(),
        message,
        bounds,
        storage,
    )
}

/// The located `unsupported-requested-capability` diagnostic naming `backend`.
fn unsupported_diagnostic_naming(
    index: usize,
    item: &GenerateRequestItem,
    occurrence: Option<&OccurrenceKey>,
    backend: Option<&str>,
    message: &str,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OutcomeDiagnostic, filament_exact::Stop> {
    let mut detail = item_detail(index, item, occurrence, bounds, storage)?;
    detail.insert("backend".to_owned(), serde_json::json!(backend));
    let (locus, occurrence_value) = detail
        .remove("claim_occurrence")
        .map(|value| (claim_locus(value.to_string()), value))
        .map_or((None, None), |(locus, value)| (Some(locus), Some(value)));
    if let Some(occurrence_value) = occurrence_value {
        detail.insert("claim_occurrence".to_owned(), occurrence_value);
    }
    Ok(OutcomeDiagnostic::new(
        Some("unsupported-requested-capability"),
        "unsupported_projection",
        locus,
        message,
    )
    .with_details(Some(detail)))
}

/// The request index, claim, kind, target, requested backend and claim
/// occurrence of a generate item, as its diagnostic details.
fn item_detail(
    index: usize,
    item: &GenerateRequestItem,
    occurrence: Option<&OccurrenceKey>,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<serde_json::Map<String, Value>, filament_exact::Stop> {
    let mut detail = serde_json::Map::from_iter([
        ("request_index".to_owned(), serde_json::json!(index)),
        ("claim".to_owned(), serde_json::json!(item.claim)),
        ("kind".to_owned(), serde_json::json!(item.kind)),
        ("target".to_owned(), serde_json::json!(item.target.as_str())),
        (
            "backend".to_owned(),
            item.backend.clone().map_or(Value::Null, Value::String),
        ),
    ]);
    if let Some(occurrence) = occurrence {
        detail.insert(
            "claim_occurrence".to_owned(),
            occurrence_detail(occurrence, bounds, storage)?,
        );
    }
    Ok(detail)
}

#[implements("FR-002-AC-37")]
#[implements("FSpec-FR-834-AC-6")]
fn outcome_diagnostic(
    diagnostic: fsl_analyze::analyze::DispositionDiagnostic,
    claim: Option<&OccurrenceKey>,
    claim_name: &str,
    target: &str,
    backend: Option<String>,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<OutcomeDiagnostic, filament_exact::Stop> {
    let mut detail = diagnostic.payload.detail();
    detail.insert("target".to_owned(), serde_json::json!(target));
    detail.insert(
        "backend".to_owned(),
        backend.map_or(Value::Null, Value::String),
    );
    let (locus, occurrence) = claim
        .map(|occurrence| {
            let detail = occurrence_detail(occurrence, bounds, storage)?;
            let locus = claim_locus(detail.to_string());
            Ok::<_, filament_exact::Stop>((Some(locus), Some(detail)))
        })
        .transpose()?
        .unwrap_or((None, None));
    if let Some(occurrence) = occurrence {
        detail.insert("claim_occurrence".to_owned(), occurrence);
    }
    let cause = diagnostic.code.cause();
    Ok(OutcomeDiagnostic::new(
        Some(cause),
        diagnostic.code.code(),
        locus,
        format!("the code generator settled claim `{claim_name}` for target `{target}` as {cause}"),
    )
    .with_details(Some(detail)))
}

/// The outcome locus of a generate item's claim: its checked-node occurrence,
/// spelled as the item's source map names it.
#[implements("FSpec-FR-834-AC-6")]
fn claim_locus(occurrence: String) -> OutcomeLocus {
    OutcomeLocus::Occurrence { occurrence }
}

#[implements("FSpec-FR-834-AC-6")]
fn occurrence_detail(
    occurrence: &OccurrenceKey,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<Value, filament_exact::Stop> {
    let node = fsl_foundation::node_wire::node_key_to_json(occurrence.node(), bounds, storage)?;
    Ok(serde_json::json!({
        "node": node.to_string(),
        "role": occurrence.origin().role().as_str(),
        "ordinal": occurrence.origin().ordinal(),
    }))
}

fn incomplete_settlement(cause: filament_exact::CancelCause) -> GenerateSettlement {
    GenerateSettlement::from_diagnostic(
        GenerateTerminal::Incomplete,
        OutcomeDiagnostic::new(
            Some("cancelled"),
            "incomplete",
            None,
            "generation was cancelled before completion",
        )
        .with_details(Some(serde_json::Map::from_iter([(
            "cancel_cause".to_owned(),
            serde_json::json!(format!("{cause:?}")),
        )]))),
    )
}

fn compile_refusal_settlement(
    refusal: &fsl_replay_spine::spine::CompileRefusal,
) -> GenerateSettlement {
    let classification = fsl_replay_spine::spine::classify_refusal(refusal);
    let terminal = match classification.class {
        fsl_replay_spine::spine::RefinementClass::Incomplete => GenerateTerminal::Incomplete,
        fsl_replay_spine::spine::RefinementClass::Unsupported
        | fsl_replay_spine::spine::RefinementClass::Prohibited => GenerateTerminal::Unsupported,
        fsl_replay_spine::spine::RefinementClass::ToolFailure => GenerateTerminal::InternalFailure,
        _ => GenerateTerminal::Refusal,
    };
    let diagnostics = refusal
        .causes()
        .into_iter()
        .map(|cause| {
            let mut diagnostic = OutcomeDiagnostic::new(
                cause.cause,
                cause.code.as_str(),
                None,
                "FSL source lifecycle refused the generate input",
            );
            if let Some(stop) = &cause.stop {
                if let (Some(setting), Some(bound)) = (stop.setting, stop.bound) {
                    diagnostic = diagnostic.with_details(Some(serde_json::Map::from_iter([
                        ("setting".to_owned(), serde_json::json!(setting)),
                        ("limit".to_owned(), serde_json::json!(bound)),
                    ])));
                }
            }
            diagnostic
        })
        .collect();
    GenerateSettlement::from_diagnostics(terminal, diagnostics).unwrap_or_else(|_| {
        internal_generate_settlement(GenerateInvariant::FslRefusalMissingDiagnostics)
    })
}

fn front_end_failure_settlement(
    failure: fsl_replay_spine::spine::FrontEndFailure,
) -> GenerateSettlement {
    match fsl_replay_spine::spine::refusal_or_fault(failure) {
        Ok(refusal) => compile_refusal_settlement(&refusal),
        Err(fault) => internal_generate_settlement(GenerateInvariant::FslStageFault(format!(
            "FSL stage fault: {fault:?}"
        ))),
    }
}

fn driver_refusal_settlement(refusal: DriverRefusal) -> GenerateSettlement {
    let terminal = match refusal.kind() {
        crate::OutcomeKind::Limit | crate::OutcomeKind::Cancelled => GenerateTerminal::Incomplete,
        crate::OutcomeKind::Fault => GenerateTerminal::InternalFailure,
        crate::OutcomeKind::Refused => GenerateTerminal::Refusal,
    };
    GenerateSettlement::from_diagnostic(
        terminal,
        OutcomeDiagnostic::new(None, refusal.code(), None, refusal.to_string()),
    )
}

macro_rules! native_limit_fields_match {
    ($left:expr, $right:expr) => {{
        let left = $left;
        let right = $right;
        left.integer_bits == right.integer_bits
            && left.decimal_digits == right.decimal_digits
            && left.scale_expansion == right.scale_expansion
            && left.text_input_bytes == right.text_input_bytes
            && left.text_scalars == right.text_scalars
            && left.normalized_scalars == right.normalized_scalars
            && left.unit_edges == right.unit_edges
            && left.value_occurrences == right.value_occurrences
    }};
}

/// The unit to compile, and the inputs FSL's typed lifecycle takes with it.
#[derive(Clone, Debug)]
pub struct CompileInput<'a> {
    /// The unit's source identity.
    pub source: SourceIdentity,
    /// The path the unit is displayed as; never opened.
    pub path: &'a str,
    /// The unit's complete-V1 source bytes.
    pub bytes: &'a [u8],
    /// The checked package's name; FSL's check names the package it builds.
    pub package_name: &'a str,
    /// FR-056's package input: domain package documents by model identity.
    pub packages: &'a fsl_model_intake::ModelPackageInput,
    /// The S1 to S3 stage limits.
    pub limits: SpineLimits,
    /// The caller-owned FSL cancellation handle. Pass a clone when the caller
    /// must retain the ability to cancel this operation from another thread.
    pub cancel: Cancel,
}

/// Owners retained by one driver request. Import and scalar calls may have
/// distinct value dimensions, while both phases share one cancellation handle
/// and one live storage ledger.
struct RequestOwner {
    cancel: Cancel,
    bounds: filament_exact::Bounds,
    scalar_bounds: Option<filament_exact::Bounds>,
    storage: filament_exact::StorageBudget,
}

fn request_storage_bound(import: u64, scalar: Option<u64>) -> u64 {
    scalar.map_or(import, |scalar| import.min(scalar))
}

#[cfg(test)]
mod request_owner_tests {
    use super::request_storage_bound;
    use ix_trace_rs::trace;

    #[test]
    #[trace("FR-020-AC-2")]
    fn scalar_and_import_storage_limits_share_the_stricter_request_ceiling() {
        assert_eq!(request_storage_bound(100, Some(80)), 80);
        assert_eq!(request_storage_bound(80, Some(100)), 80);
        assert_eq!(request_storage_bound(100, None), 100);
    }
}

/// The value bounds of an import and the storage ledger one request shares
/// across its strict reads and native joins, so it admits both ceilings.
fn import_owners(
    imports: &fsl_package_base::V2ReadLimits,
    cancel: &Cancel,
) -> (filament_exact::Bounds, filament_exact::StorageBudget) {
    let (bounds, _) = imports.read_resources(cancel);
    let storage = filament_exact::StorageBudget::new(
        filament_exact::StorageClass::Workspace,
        imports.storage.saturating_add(imports.read_storage_bytes),
    );
    (bounds, storage)
}

impl RequestOwner {
    #[implements("FR-020-AC-2")]
    fn new(input: &CompileInput<'_>, scalar: Option<ScalarExecutionInput<'_>>) -> Self {
        let (bounds, import_storage) = import_owners(&input.limits.imports, &input.cancel);
        let scalar_bounds = scalar.map(|scalar| {
            filament_exact::Bounds::new(scalar.call.accounting, input.cancel.clone())
        });
        let storage = scalar.map_or(import_storage.clone(), |scalar| {
            filament_exact::StorageBudget::new(
                filament_exact::StorageClass::Workspace,
                request_storage_bound(
                    import_storage.bound(),
                    Some(scalar.call.storage.builder_bytes),
                ),
            )
        });
        Self {
            cancel: input.cancel.clone(),
            bounds,
            scalar_bounds,
            storage,
        }
    }
}

/// One item settled `supported` and routed: the input CG generation takes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Routed {
    /// The item's request index.
    pub request_index: usize,
    /// The routed backend, as `route` returned it.
    pub candidate: Candidate,
    /// That backend's CG kind, from the pre-negotiation conversion.
    pub kind: BackendKind,
}

impl Routed {
    /// The routed `BackendId`.
    pub fn backend(&self) -> &BackendId {
        self.candidate.id()
    }
}

/// Step 7's inputs: one optional context per CG backend kind. A routed
/// item whose kind has no context refuses the run
/// ([`DriverRefusal::Generation`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct GenerationInput<'a> {
    /// The Kani context.
    pub kani: Option<KaniInput<'a>>,
    /// Optional caller input that binds selected scalar Kani harnesses to
    /// one unchanged FSL call and executes each generated artifact natively.
    pub scalar_execution: Option<ScalarExecutionInput<'a>>,
}

/// Caller-owned values required to bind and execute a routed scalar harness.
#[derive(Clone, Copy, Debug)]
pub struct ScalarExecutionInput<'a> {
    /// The exact FSL call selected by the caller.
    pub call: &'a Call,
    /// Caller-selected FSL replay limits retained for the later replay step.
    pub replay_limits: fsl_replay_base::bounds::ReplayLimits,
    /// The same object environment supplied to the FSL call.
    pub environment: &'a ObjectEnvironment,
    /// Native runner settings, when this call also requests same-artifact
    /// proof and execution. Omitting these retains the bound production
    /// context for a later runner step.
    pub native: Option<ScalarNativeInput<'a>>,
}

/// Inputs for CG's same-artifact native scalar runner.
#[derive(Clone, Copy, Debug)]
pub struct ScalarNativeInput<'a> {
    /// Installed bounded Kani launcher used for the generated harness.
    pub installation: &'a KaniInstallation,
    /// Caller-owned target directory; CG stages the executed package privately.
    pub target_directory: &'a Path,
}

/// The Kani generation context, including CG FR-028's proof ceilings.
#[derive(Clone, Copy, Debug)]
pub struct KaniInput<'a> {
    /// Caller-supplied resource ceilings embedded in every generated harness.
    pub ceilings: cg::ProofCeilings,
    /// Rust path of the customer subject.
    pub subject_path: &'a str,
    /// Loop unwind bound.
    pub unwind: u32,
}

/// A completed run.
#[derive(Debug)]
pub struct Driven<'a> {
    /// Only FSL export-refused items, keyed by their original driver index.
    pub item_refusals: Vec<ItemRefusal>,
    /// The S4 in-process package.
    package: CheckedUnit,
    /// The E4 wire output: the v2 bytes.
    emitted: EmittedPackage,
    /// E5: the emitted bytes as IR's reader admitted them.
    checked: Arc<CheckedPackageV2>,
    /// CG's settlement of each export-bound item, in driver request order.
    pub settlements: Vec<ContractItemSettlement>,
    /// All FSL-produced request items, including export-refused items. Only
    /// bound entries construct the CG envelope or FR-331 process request.
    pub request_items: Vec<RequirementItem>,
    /// Immutable original request index and occurrence of each item, for replay
    /// association: the public inventory above is the caller's to edit.
    replay_items: Vec<(usize, OccurrenceKey)>,
    /// Every item settled `supported`, with its routed backend, in request
    /// order.
    pub routed: Vec<Routed>,
    /// CG's generation output for the routed items, in ascending request
    /// index. Empty when nothing was routed. Its `claim_map` is the FR-014
    /// claim map CG derived for the Kani group (IR-294), `Some` whenever one
    /// ran; a caller writes it as `claim-map.json`.
    generation: RoutedGeneration,
    /// Each native scalar execution, keyed to the exact routed request item.
    scalar_executions: Vec<ScalarExecution<'a>>,
}

impl Driven<'_> {
    pub(crate) fn replay_item(&self, index: usize) -> Option<&(usize, OccurrenceKey)> {
        self.replay_items.get(index)
    }

    /// The compiled in-process FSL package.
    pub fn package(&self) -> &CheckedUnit {
        &self.package
    }

    /// The emitted package bytes and identity.
    pub fn emitted(&self) -> &EmittedPackage {
        &self.emitted
    }

    /// The admitted emitted package.
    pub fn checked(&self) -> &CheckedPackageV2 {
        &self.checked
    }

    /// The immutable generation result produced from the admitted package.
    pub fn generation(&self) -> &RoutedGeneration {
        &self.generation
    }

    /// Native scalar executions retained for later replay composition.
    ///
    /// The collection is read-only so callers cannot detach or replace a
    /// verified execution context after the driver has authenticated it.
    pub fn scalar_executions(&self) -> &[ScalarExecution<'_>] {
        &self.scalar_executions
    }
}

/// The call, occurrence binding, and CG's same-artifact native receipt for a
/// routed scalar item. This is retained for a later replay consumer; it does
/// not settle or replay the outcome.
pub struct ScalarExecution<'a> {
    /// The driver's original request index.
    request_index: usize,
    /// The caller-owned FSL call retained for later replay composition.
    call: &'a Call,
    /// The object environment used by the same FSL binding call.
    environment: ObjectEnvironment,
    /// The caller's original cancellation handle, shared with FSL and CG.
    cancel: Cancel,
    /// Exact FSL replay limits retained alongside the native observation.
    replay_limits: fsl_replay_base::bounds::ReplayLimits,
    /// Effective shared request storage ceiling used by the receipt.
    storage_bytes: u64,
    /// The FSL requirement occurrence selected for this routed item.
    occurrence: ScalarOccurrence,
    /// Concrete FSL-bound operands in the generated harness argument order.
    operands: fsl_replay_spine::spine::BoundScalarOperands,
    /// CG's opaque proof/native receipt for the executed immutable snapshot.
    receipt: Option<cg::KaniScalarNativeReceipt>,
}

impl ScalarExecution<'_> {
    /// Original request index associated with this execution.
    pub fn request_index(&self) -> usize {
        self.request_index
    }

    /// The exact caller call retained during binding and native execution.
    pub fn call(&self) -> &Call {
        &self.call
    }

    /// Object environment retained during binding.
    pub fn environment(&self) -> &ObjectEnvironment {
        &self.environment
    }

    /// Shared cancellation handle used for the request and native execution.
    pub fn cancel(&self) -> &Cancel {
        &self.cancel
    }

    /// Caller replay limits retained with this execution.
    pub fn replay_limits(&self) -> fsl_replay_base::bounds::ReplayLimits {
        self.replay_limits
    }

    /// Effective storage ceiling shared by import and scalar phases.
    pub fn storage_bytes(&self) -> u64 {
        self.storage_bytes
    }

    /// Exact occurrence selected for this request item.
    pub fn occurrence(&self) -> &ScalarOccurrence {
        &self.occurrence
    }

    /// FSL-bound operands in generated harness order.
    pub fn operands(&self) -> &fsl_replay_spine::spine::BoundScalarOperands {
        &self.operands
    }

    /// CG's opaque receipt, when native execution was requested.
    pub fn receipt(&self) -> Option<&cg::KaniScalarNativeReceipt> {
        self.receipt.as_ref()
    }
}

impl std::fmt::Debug for ScalarExecution<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScalarExecution")
            .field("request_index", &self.request_index)
            .field("call", &self.call)
            .field("environment", &self.environment)
            .field("replay_limits", &self.replay_limits)
            .field("occurrence", &self.occurrence)
            .field("operands", &self.operands)
            .field("receipt", &self.receipt)
            .finish_non_exhaustive()
    }
}

/// One FSL export refusal, preserving its occurrence and driver index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemRefusal {
    /// Original index among all driver request items.
    pub request_index: usize,
    /// FSL's exact requested occurrence.
    pub occurrence: OccurrenceKey,
    /// FSL's unchanged typed refusal.
    pub refusal: ExportRefusal,
}

/// The export's one decision per original driver position.
struct ExportPartition {
    bound_indices: Vec<usize>,
    item_refusals: Vec<ItemRefusal>,
}

impl ExportPartition {
    fn includes(&self, request_index: usize) -> bool {
        self.bound_indices.binary_search(&request_index).is_ok()
    }
}

/// Run one request through the driver's steps (see the crate docs).
///
/// `registry` is the value [`crate::build_registry`] built. The items to
/// negotiate are not supplied by the caller: they are written from the
/// compiled unit's own checked requirement records
/// (`CheckedPackage::checker_record().requirements()`, FR-062, FR-075), one item per
/// record in occurrence-key order (`items_from_requirements`). `named` is
/// the backend every item's candidate set is built against, when the
/// request names one; `generation` holds the context of each CG backend
/// kind an item may be routed to.
#[implements("FR-020-AC-2")]
pub fn drive<'a>(
    upstream: &impl Upstream,
    input: CompileInput<'_>,
    registry: &AdmittedRegistry,
    named: Option<&BackendId>,
    generation_input: GenerationInput<'a>,
) -> Result<Driven<'a>, DriverRefusal> {
    let owners = RequestOwner::new(&input, generation_input.scalar_execution);
    let bounds = &owners.bounds;
    let storage = &owners.storage;
    // Steps 1 and 2: S1 to S4, then the E4 emitter.
    let (checked_unit, models, emitted_unit) = upstream.compile(
        input.source.clone(),
        input.path,
        input.bytes,
        input.package_name,
        input.packages,
        input.limits,
        &owners.cancel,
        bounds,
        storage,
    )?;
    let emitted = emitted_unit.package().clone();
    // E5: IR admits the emitted bytes.
    let checked = Arc::new(handoff(
        upstream,
        &models,
        &checked_unit,
        &emitted_unit,
        input.limits.imports,
        input.limits.package.emit(),
        bounds,
        storage,
    )?);
    // E4's source provision is needed through E5 for diagnostics, then the
    // returned CheckedUnit remains the driver's bounded source owner.
    drop(emitted_unit);

    // FR-075: one item per requirement record, in occurrence-key order.
    let items = items_from_requirements(
        checked_unit.package().checker_record().requirements(),
        registry,
        named,
    );
    let partition = if upstream.has_abstraction_relation(checked_unit.package()) {
        let keys = items
            .iter()
            .map(|item| item.occurrence().clone())
            .collect::<Vec<_>>();
        let results = upstream
            .export_bindings(checked_unit.package(), &keys, bounds, storage)
            .map_err(DriverRefusal::BindingsStopped)?;
        if results.len() != items.len() {
            return Err(DriverRefusal::Fault(DriverFault::ExportCount {
                requested: items.len(),
                returned: results.len(),
            }));
        }
        let mut partition = ExportPartition {
            bound_indices: Vec::with_capacity(items.len()),
            item_refusals: Vec::new(),
        };
        for (request_index, result) in results.into_iter().enumerate() {
            match result {
                Ok(bound_item) if bound_item.item == keys[request_index] => {
                    partition.bound_indices.push(request_index);
                }
                Ok(_) => {
                    return Err(DriverRefusal::Fault(DriverFault::ExportUnknownItem {
                        item: keys[request_index].clone(),
                    }));
                }
                Err(ExportRefusal::UnknownItem { item }) => {
                    return Err(DriverRefusal::Fault(DriverFault::ExportUnknownItem {
                        item,
                    }));
                }
                Err(refusal @ ExportRefusal::ForeignOperation { .. })
                | Err(refusal @ ExportRefusal::MissingOperationFrame { .. }) => {
                    let refusal_item = match &refusal {
                        ExportRefusal::ForeignOperation { item, .. }
                        | ExportRefusal::MissingOperationFrame { item, .. } => item,
                        ExportRefusal::UnknownItem { item } => item,
                        ExportRefusal::Unbound { item, .. } => item,
                        ExportRefusal::Fault(_) => {
                            return Err(DriverRefusal::BindingsExport(refusal));
                        }
                    };
                    if refusal_item != &keys[request_index] {
                        return Err(DriverRefusal::Fault(DriverFault::ExportUnknownItem {
                            item: refusal_item.clone(),
                        }));
                    }
                    partition.item_refusals.push(ItemRefusal {
                        request_index,
                        occurrence: keys[request_index].clone(),
                        refusal,
                    });
                }
                Err(refusal @ ExportRefusal::Fault(_)) => {
                    return Err(DriverRefusal::BindingsExport(refusal));
                }
                Err(ExportRefusal::Unbound { item, .. }) if item != keys[request_index] => {
                    return Err(DriverRefusal::Fault(DriverFault::ExportUnknownItem {
                        item,
                    }));
                }
                Err(refusal @ ExportRefusal::Unbound { .. }) => {
                    partition.item_refusals.push(ItemRefusal {
                        request_index,
                        occurrence: keys[request_index].clone(),
                        refusal,
                    })
                }
            }
        }
        partition
    } else {
        ExportPartition {
            bound_indices: (0..items.len()).collect(),
            item_refusals: Vec::new(),
        }
    };
    let lowered = lower_driver_request(
        &checked,
        &items,
        &partition,
        &upstream.requirement_records(checked_unit.package()),
        bounds,
        storage,
    )?;

    // T-13 order: the `route` candidate step, then every registered
    // BackendId through CG's one conversion, then E7.
    let manifests = registry.manifest_snapshot();
    let named_backends = vec![named.cloned(); items.len()];
    let prepared = envelope(
        registry,
        manifests,
        &checked,
        &items,
        &partition,
        &named_backends,
        &lowered,
    )?;
    let kinds = convert_backends(upstream, registry, &prepared.generation_descriptors)?;
    let settlements = upstream
        .negotiate(
            &checked,
            &lowered.contract_package,
            &lowered.positions,
            &prepared.envelope,
            bounds,
            storage,
        )
        .map_err(|error| DriverRefusal::from(*error))?;
    let in_order = settlements.len() == partition.bound_indices.len()
        && settlements
            .iter()
            .map(|settlement| settlement.request_index)
            .eq(partition.bound_indices.iter().copied());
    if !in_order {
        return Err(DriverRefusal::Fault(DriverFault::SettlementCount {
            requested: partition.bound_indices.len(),
            settled: settlements.len(),
        }));
    }

    // The routing step: the `supported` items, and only those.
    let routed = route_supported(upstream, &settlements, &prepared.candidate_sets, &kinds)?;

    // Step 7: CG generation for the routed items.
    let generation = generate(
        upstream,
        &checked,
        &prepared.generation_descriptors,
        &items,
        &routed,
        generation_input,
        &lowered,
        &bounds,
        &storage,
    )?;

    let scalar_executions = if let Some(scalar_input) = generation_input.scalar_execution {
        execute_scalar_items(
            &generation,
            &checked_unit,
            &models,
            &checked,
            &owners.cancel,
            storage,
            owners.scalar_bounds.as_ref(),
            &items,
            scalar_input,
        )?
    } else {
        Vec::new()
    };

    Ok(Driven {
        package: checked_unit,
        emitted,
        checked,
        item_refusals: partition.item_refusals,
        settlements,
        replay_items: items
            .iter()
            .map(|item| (item.index().get(), item.occurrence().clone()))
            .collect(),
        request_items: items,
        routed,
        generation,
        scalar_executions,
    })
}

#[implements("FR-009-AC-26")]
fn execute_scalar_items<'a>(
    generation: &RoutedGeneration,
    checked_unit: &CheckedUnit,
    models: &AdmittedModels,
    admitted: &CheckedPackageV2,
    cancel: &Cancel,
    storage: &filament_exact::StorageBudget,
    bounds: Option<&filament_exact::Bounds>,
    items: &[RequirementItem],
    scalar: ScalarExecutionInput<'a>,
) -> Result<Vec<ScalarExecution<'a>>, DriverRefusal> {
    let mut executions = Vec::new();
    let scalar_bounds = bounds.expect("a scalar execution has request-owned scalar bounds");
    let exec = fsl_foundation::exec::Exec::route_root(
        scalar_bounds,
        fsl_foundation::exec::StorageOwner::new(storage.clone(), "storage.builder_bytes"),
    );
    for generated in &generation.items {
        let cg::KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &generated.output
        else {
            continue;
        };
        let item = items
            .iter()
            .find(|item| item.index().get() == generated.request_index)
            .ok_or_else(|| DriverRefusal::Fault(DriverFault::NativeReceiptMismatch))?;
        let occurrence = ScalarOccurrence {
            function: scalar.call.function.clone(),
            application: item.node().clone(),
            occurrence: item.occurrence().clone(),
        };
        let bound = match fsl_replay_engine::spine::bind_scalar_operands(
            admitted,
            models,
            checked_unit,
            scalar.call,
            &occurrence,
            scalar.environment,
            &exec,
        )
        .map_err(DriverRefusal::ScalarCall)?
        {
            BindOutcome::Bound(bound) => bound,
            BindOutcome::Refused(refusal) => {
                return Err(DriverRefusal::ScalarBinding(refusal));
            }
        };
        if !bound_operands_match_identity(&bound, &harness.identity.arguments) {
            return Err(DriverRefusal::Fault(DriverFault::NativeReceiptMismatch));
        }
        let operand_values = bound.values();
        let receipt = if let Some(native) = scalar.native {
            let artifacts = generation
                .oracle_artifacts
                .as_deref()
                .ok_or_else(|| DriverRefusal::Fault(DriverFault::NativeReceiptMismatch))?;
            let table = cg::TractabilityTable::shipped_general_route_scalar().map_err(|error| {
                DriverRefusal::Generation(cg::RoutedGenerationError::Kani(
                    cg::KaniObligationError::TractabilityTable(error),
                ))
            })?;
            refuse_scalar_if_not_tractable(&cg::KaniExecutableHarness::Scalar(harness), &table)?;
            let receipt = cg::execute_kani_scalar_native(&KaniScalarNativeRequest {
                bounds: scalar_bounds,
                storage,
                installation: native.installation,
                harness,
                oracle_artifacts: artifacts,
                operands: &operand_values,
                target_directory: native.target_directory,
            })
            .map_err(DriverRefusal::ScalarNative)?;
            verify_native_receipt(
                &receipt,
                artifacts,
                harness,
                &operand_values,
                scalar.call.accounting,
                storage.bound(),
            )?;
            Some(receipt)
        } else {
            None
        };
        executions.push(ScalarExecution {
            request_index: generated.request_index,
            call: scalar.call,
            environment: scalar.environment.clone(),
            cancel: cancel.clone(),
            replay_limits: scalar.replay_limits,
            storage_bytes: storage.bound(),
            occurrence,
            operands: bound.clone(),
            receipt,
        });
    }
    Ok(executions)
}

fn bound_operands_match_identity(
    bound: &fsl_replay_spine::spine::BoundScalarOperands,
    arguments: &[cg::ScalarObligationArgument],
) -> bool {
    bound.operands().len() == arguments.len()
        && bound.operands().iter().zip(arguments).enumerate().all(
            |(ordinal, (operand, argument))| {
                operand.ordinal == ordinal as u64
                    && i128::from(argument.minimum) == operand.range.lower
                    && i128::from(argument.maximum) == operand.range.upper
            },
        )
}

fn verify_native_receipt(
    receipt: &cg::KaniScalarNativeReceipt,
    artifacts: &[cg::Artifact],
    harness: &cg::KaniScalarObligationHarness,
    operands: &[i64],
    retained_limits: filament_exact::ValueLimits,
    retained_storage_bytes: u64,
) -> Result<(), DriverRefusal> {
    if !native_limits_match(receipt, &retained_limits, retained_storage_bytes) {
        return Err(DriverRefusal::Fault(
            DriverFault::NativeExecutionLimitsMismatch,
        ));
    }
    if receipt.harness_identity() != &harness.identity
        || receipt.operands() != operands
        || !receipt_driver_bytes_match(receipt.staged_entries(), artifacts, harness)
    {
        return Err(DriverRefusal::Fault(DriverFault::NativeReceiptMismatch));
    }
    Ok(())
}

fn native_limits_match(
    receipt: &cg::KaniScalarNativeReceipt,
    retained: &filament_exact::ValueLimits,
    retained_storage_bytes: u64,
) -> bool {
    native_limit_fields_match!(receipt.bounds_observation().limits(), retained)
        && native_storage_matches(
            receipt.bounds_observation().storage_bytes(),
            retained_storage_bytes,
        )
}

#[implements("FR-009-AC-12")]
fn native_storage_matches(receipt_storage_bytes: u64, request_storage_bytes: u64) -> bool {
    receipt_storage_bytes == request_storage_bytes
}

#[implements("FR-009-AC-26")]
fn refuse_scalar_if_not_tractable(
    harness: &cg::KaniExecutableHarness<'_>,
    table: &cg::TractabilityTable,
) -> Result<(), DriverRefusal> {
    cg::refuse_if_not_tractable(harness, table).map_err(|refusal| match refusal {
        cg::DecidedRunRefusal::NotTractable {
            harness_path,
            refusal,
        } => DriverRefusal::ScalarNotTractable {
            harness_path,
            refusal,
        },
        cg::DecidedRunRefusal::StaleEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        } => DriverRefusal::ScalarStaleTractabilityEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        },
        cg::DecidedRunRefusal::Execution(_) => {
            DriverRefusal::Fault(DriverFault::NativeReceiptMismatch)
        }
    })
}

#[cfg(test)]
fn fsl_limit_fields_match(
    left: &filament_exact::ValueLimits,
    right: &filament_exact::ValueLimits,
) -> bool {
    native_limit_fields_match!(left, right)
}

fn receipt_driver_bytes_match(
    staged: &[(String, Vec<u8>)],
    artifacts: &[cg::Artifact],
    harness: &cg::KaniScalarObligationHarness,
) -> bool {
    driver_entries_match(
        staged,
        artifacts,
        &harness.rust.contents,
        &harness.record.path,
        &harness.record.contents,
    )
}

fn driver_entries_match(
    staged: &[(String, Vec<u8>)],
    artifacts: &[cg::Artifact],
    harness_rust: &str,
    harness_record_path: &str,
    harness_record: &str,
) -> bool {
    let find = |path: &str| {
        staged
            .iter()
            .find(|entry| entry.0 == path)
            .map(|entry| &entry.1)
    };
    if find("src/lib.rs").is_none_or(|bytes| bytes != harness_rust.as_bytes())
        || find(harness_record_path).is_none_or(|bytes| bytes != harness_record.as_bytes())
    {
        return false;
    }
    artifacts.iter().all(|artifact| {
        let staged_path = if artifact.path == "src/lib.rs" {
            "src/oracle-artifacts-lib.rs"
        } else {
            &artifact.path
        };
        find(staged_path).is_some_and(|bytes| bytes == artifact.contents.as_bytes())
    })
}

/// CG generation over `routed`. Each item's node is resolved by lookup in
/// the admitted package, never converted from its wire spelling. Nothing
/// routed means no call.
fn generate(
    upstream: &impl Upstream,
    checked: &CheckedPackageV2,
    descriptors: &[cg::NegotiationDescriptor],
    items: &[RequirementItem],
    routed: &[Routed],
    generation: GenerationInput<'_>,
    lowered: &LoweredDriverRequest,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<RoutedGeneration, DriverRefusal> {
    if routed.is_empty() {
        return Ok(RoutedGeneration::default());
    }
    let mut generation_items = Vec::with_capacity(routed.len());
    for item in routed {
        let request_index = item.request_index;
        let node = items
            .get(request_index)
            .ok_or(DriverRefusal::Fault(DriverFault::RoutingTarget))?
            .node();
        let node_id = resolve_checked_node(checked_node_keys(checked), node, request_index)?;
        let descriptor = descriptors
            .iter()
            .find(|descriptor| descriptor.identity() == item.candidate.id().as_str())
            .ok_or(DriverRefusal::Fault(DriverFault::AdmittedManifestMissing))?;
        let generation_item = cg::RoutedGenerationItem::from_descriptor(
            request_index,
            node_id.clone(),
            item.candidate.clone(),
            descriptor,
        )
        .map_err(|_| DriverRefusal::Fault(DriverFault::RoutingTarget))?
        .with_scalar_selection(
            &lowered.contract_package,
            lowered
                .result_selections
                .get(request_index)
                .cloned()
                .ok_or(DriverRefusal::Fault(DriverFault::RoutingTarget))?,
        );
        let generation_item = if item.kind == cg::BackendKind::Kani {
            let requirement = lowered
                .requirements
                .get(request_index)
                .cloned()
                .flatten()
                .ok_or_else(|| {
                    DriverRefusal::Fault(DriverFault::RequirementRecordAbsent {
                        request_index,
                        occurrence: items[request_index].occurrence().clone(),
                    })
                })?;
            generation_item.with_requirement(requirement)
        } else {
            generation_item
        };
        generation_items.push(generation_item);
    }
    let contexts = cg::GenerationContexts {
        kani: generation.kani.map(|kani| cg::KaniGenerationContext {
            ceilings: kani.ceilings,
            unwind: cg::kani::abi::KaniUnwind::Explicit(kani.unwind),
            requirement_records: &lowered.records,
        }),
    };
    let mut context = cg::GenerationContext::new(bounds.clone(), storage.clone());
    upstream
        .generate(
            &mut context,
            checked,
            &lowered.contract_package,
            &lowered.positions,
            &generation_items,
            &contexts,
        )
        .map_err(DriverRefusal::Generation)
}

struct LoweredDriverRequest {
    contract_package: filament_contract_model::ContractPackageV1,
    positions: Vec<cg::ContractRequestPosition>,
    result_selections: Vec<cg::ContractDriverResultSelection>,
    /// FR-020: the requirement for each request index, `None` at an excluded
    /// position and at a bound item with no `value-validity` record.
    requirements: Vec<Option<cg::RoutedRequirement>>,
    /// FR-020: one entry for every `value-validity` record of the package.
    records: cg::RequirementRecords,
}

/// The projection of FSL's requirement records into CG's typed input
/// (FR-020).
struct RequirementProjection {
    requirements: Vec<Option<cg::RoutedRequirement>>,
    records: cg::RequirementRecords,
}

/// Why a FSL node does not resolve in the admitted package.
enum NodeLookup {
    Unknown,
    Ambiguous,
}

/// Every V2 node of the admitted package paired with its structural key.
fn checked_node_keys(
    checked: &CheckedPackageV2,
) -> impl Iterator<Item = (&CheckedNodeId, &CheckedNodeId)> {
    checked
        .resolved_graph()
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| {
            checked
                .structural_key_at(index)
                .map(|key| (&node.node_id, key))
        })
}

/// The one node walk: the V2 node whose structural key is `node`.
fn select_node<'a>(
    nodes: impl Iterator<Item = (&'a CheckedNodeId, &'a CheckedNodeId)>,
    node: &filament_exact::NodeKey,
) -> Result<&'a CheckedNodeId, NodeLookup> {
    let mut matches = nodes.filter_map(|(id, key)| structural_key_matches(key, node).then_some(id));
    let selected = matches.next().ok_or(NodeLookup::Unknown)?;
    if matches.next().is_some() {
        return Err(NodeLookup::Ambiguous);
    }
    Ok(selected)
}

/// The V2 node of `node` in the admitted package, by the walk FR-001 uses.
fn lookup_checked_node<'a>(
    checked: &'a CheckedPackageV2,
    node: &filament_exact::NodeKey,
) -> Result<&'a CheckedNodeId, NodeLookup> {
    select_node(checked_node_keys(checked), node)
}

/// IR's occurrence role for a FSL role spelling.
fn occurrence_role(role: &str) -> Option<filament_contract_model::CheckedOccurrenceRole> {
    use filament_contract_model::CheckedOccurrenceRole as Role;
    match role {
        "declaration" => Some(Role::Declaration),
        "type" => Some(Role::Type),
        "expression" => Some(Role::Expression),
        "anchor" => Some(Role::Anchor),
        "claim" => Some(Role::Claim),
        "generated" => Some(Role::Generated),
        _ => None,
    }
}

/// A package record's FSL occurrence key as CG's `RequirementOccurrence`,
/// in the admitted package's V2 frame. A record has no request index, so a
/// failure is the record-level fault naming the record's `record` key.
fn record_occurrence(
    checked: &CheckedPackageV2,
    record: &OccurrenceKey,
    occurrence: &OccurrenceKey,
) -> Result<cg::RequirementOccurrence, DriverRefusal> {
    let unresolved = |cause| {
        DriverRefusal::Fault(DriverFault::RequirementRecordUnresolved {
            occurrence: record.clone(),
            cause,
        })
    };
    let node_id = lookup_checked_node(checked, occurrence.node())
        .map_err(|lookup| {
            unresolved(match lookup {
                NodeLookup::Unknown => RequirementRecordUnresolvedCause::UnknownNode {
                    node: occurrence.node().clone(),
                },
                NodeLookup::Ambiguous => RequirementRecordUnresolvedCause::AmbiguousNode {
                    node: occurrence.node().clone(),
                },
            })
        })?
        .clone();
    let role = occurrence_role(occurrence.origin().role().as_str()).ok_or_else(|| {
        unresolved(RequirementRecordUnresolvedCause::UnknownOccurrenceRole {
            role: occurrence.origin().role().as_str().to_owned(),
        })
    })?;
    Ok(cg::RequirementOccurrence {
        node_id,
        role,
        ordinal: occurrence.origin().ordinal(),
    })
}

/// A package record's result-bound node in the admitted package's V2 frame.
fn record_node(
    checked: &CheckedPackageV2,
    record: &OccurrenceKey,
    node: &filament_exact::NodeKey,
) -> Result<CheckedNodeId, DriverRefusal> {
    lookup_checked_node(checked, node)
        .cloned()
        .map_err(|lookup| {
            DriverRefusal::Fault(DriverFault::RequirementRecordUnresolved {
                occurrence: record.clone(),
                cause: match lookup {
                    NodeLookup::Unknown => {
                        RequirementRecordUnresolvedCause::UnknownNode { node: node.clone() }
                    }
                    NodeLookup::Ambiguous => {
                        RequirementRecordUnresolvedCause::AmbiguousNode { node: node.clone() }
                    }
                },
            })
        })
}

/// FR-020: project the FSL requirement of every export-bound
/// `value-validity` item that has a record, and the package's whole set of
/// `value-validity` records, from the one `map`. Only the `value-validity`
/// capability projects, because CG keys its records by occurrence alone and
/// two capabilities can share one. An item of another capability, and an
/// item with no record, projects `None` and raises nothing here; the absent
/// record of a routed item is refused when the generation items are built.
/// Items resolve first (request-indexed faults), then the package records.
fn project_requirements(
    checked: &CheckedPackageV2,
    items: &[RequirementItem],
    partition: &ExportPartition,
    map: &RequirementMap,
) -> Result<RequirementProjection, DriverRefusal> {
    let mut requirements = Vec::with_capacity(items.len());
    for (request_index, item) in items.iter().enumerate() {
        if !partition.includes(request_index)
            || map
                .get_kind(item.occurrence(), Capability::ValueValidity)
                .is_none()
        {
            requirements.push(None);
            continue;
        }
        let occurrence = |key: &OccurrenceKey| {
            contract_occurrence(checked, key, request_index)
                .map(|key| cg::RequirementOccurrence::from(&key))
        };
        let result_bound = resolve_checked_node(
            checked_node_keys(checked),
            item.result_bound(),
            request_index,
        )?
        .clone();
        let path_condition = item
            .path_condition()
            .iter()
            .map(|guard| {
                Ok(cg::RequirementGuard {
                    occurrence: occurrence(guard.occurrence())?,
                    holds: guard.holds(),
                })
            })
            .collect::<Result<Vec<_>, DriverRefusal>>()?;
        requirements.push(Some(cg::RoutedRequirement {
            occurrence: occurrence(item.occurrence())?,
            result_bound,
            conversion_context: item.conversion_context().map(occurrence).transpose()?,
            path_condition,
        }));
    }
    let mut records = BTreeMap::new();
    for (key, record) in map.iter() {
        if record.requirements().kind() != Capability::ValueValidity {
            continue;
        }
        let occurrence = record_occurrence(checked, key, key)?;
        let conversion = record
            .conversion_context()
            .map(|conversion| record_occurrence(checked, key, conversion))
            .transpose()?;
        let path_condition = record
            .path_condition()
            .iter()
            .map(|guard| {
                Ok(cg::RequirementGuard {
                    occurrence: record_occurrence(checked, key, guard.occurrence())?,
                    holds: guard.holds(),
                })
            })
            .collect::<Result<Vec<_>, DriverRefusal>>()?;
        records.insert(
            occurrence,
            cg::RequirementRecordInput {
                result_bound: record_node(checked, key, &record.result_bound().node())?,
                conversion_context: conversion,
                path_condition,
            },
        );
    }
    Ok(RequirementProjection {
        requirements,
        records: cg::RequirementRecords::new(records),
    })
}

/// Project FR-020 from the same strict V2 rows that admitted the checked-
/// package route. This preserves records not named by the current request and
/// never reconstructs a semantic `RequirementMap` from package bytes.
fn project_package_requirements(
    checked: &CheckedPackageV2,
    items: &[RequirementItem],
    partition: &ExportPartition,
    rows: &GeneratePackageRequirementRows<'_>,
) -> Result<RequirementProjection, DriverRefusal> {
    let mut requirements = Vec::with_capacity(items.len());
    for (request_index, item) in items.iter().enumerate() {
        if !partition.includes(request_index) || item.kind() != Capability::ValueValidity {
            requirements.push(None);
            continue;
        }
        let occurrence = |key: &OccurrenceKey| {
            contract_occurrence(checked, key, request_index)
                .map(|key| cg::RequirementOccurrence::from(&key))
        };
        let result_bound = resolve_checked_node(
            checked_node_keys(checked),
            item.result_bound(),
            request_index,
        )?
        .clone();
        let path_condition = item
            .path_condition()
            .iter()
            .map(|guard| {
                Ok(cg::RequirementGuard {
                    occurrence: occurrence(guard.occurrence())?,
                    holds: guard.holds(),
                })
            })
            .collect::<Result<Vec<_>, DriverRefusal>>()?;
        requirements.push(Some(cg::RoutedRequirement {
            occurrence: occurrence(item.occurrence())?,
            result_bound,
            conversion_context: item.conversion_context().map(occurrence).transpose()?,
            path_condition,
        }));
    }

    let mut records = BTreeMap::new();
    for row in rows.value_validity_records() {
        let Some(key) = row
            .record_occurrence()
            .map_err(DriverRefusal::LoweringStopped)?
        else {
            return Err(DriverRefusal::Fault(
                DriverFault::ContractLoweringIncomplete,
            ));
        };
        let occurrence = record_occurrence(checked, &key, &key)?;
        let conversion = row
            .conversion_occurrence()
            .map_err(DriverRefusal::LoweringStopped)?
            .flatten()
            .map(|conversion| record_occurrence(checked, &key, &conversion))
            .transpose()?;
        let path_condition = row
            .path_condition()
            .iter()
            .map(|guard| {
                // The pinned model view carries the guard's node and its
                // expression-occurrence ordinal; they are the guard's
                // checked identity.
                Ok(cg::RequirementGuard {
                    occurrence: cg::RequirementOccurrence {
                        node_id: guard.guard.clone(),
                        role: filament_contract_model::CheckedOccurrenceRole::Expression,
                        ordinal: guard.occurrence,
                    },
                    holds: guard.holds,
                })
            })
            .collect::<Result<Vec<_>, DriverRefusal>>()?;
        let Some(result_bound) = row
            .result_bound_key()
            .map_err(DriverRefusal::LoweringStopped)?
        else {
            return Err(DriverRefusal::Fault(
                DriverFault::RequirementRecordUnresolved {
                    occurrence: key.clone(),
                    cause: RequirementRecordUnresolvedCause::UnknownNode {
                        node: key.node().clone(),
                    },
                },
            ));
        };
        records.insert(
            occurrence,
            cg::RequirementRecordInput {
                result_bound: record_node(checked, &key, &result_bound)?,
                conversion_context: conversion,
                path_condition,
            },
        );
    }
    Ok(RequirementProjection {
        requirements,
        records: cg::RequirementRecords::new(records),
    })
}

/// Lower each admitted driver item and its FSL-selected result context once.
/// The same package and positions bind CG negotiation preflight and generation.
fn lower_driver_request(
    checked: &CheckedPackageV2,
    items: &[RequirementItem],
    partition: &ExportPartition,
    map: &RequirementMap,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
) -> Result<LoweredDriverRequest, DriverRefusal> {
    lower_driver_request_with(checked, items, partition, bounds, storage, || {
        project_requirements(checked, items, partition, map)
    })
}

/// Lower the request positions, deriving the requirement projection through
/// `project` only after every item's own FR-001 checks have passed. Source
/// compilation supplies the `RequirementMap` adapter above; native-generate's
/// strict package route supplies the equivalent typed projection from its
/// admitted V2 rows. The order is the same on both routes, so which fault a
/// request with several is refused with does not depend on the route.
fn lower_driver_request_with(
    checked: &CheckedPackageV2,
    items: &[RequirementItem],
    partition: &ExportPartition,
    bounds: &filament_exact::Bounds,
    storage: &filament_exact::StorageBudget,
    project: impl FnOnce() -> Result<RequirementProjection, DriverRefusal>,
) -> Result<LoweredDriverRequest, DriverRefusal> {
    // FR-001 first: every item's own application, occurrence and conversion
    // resolve (request-indexed faults) before any package record is read.
    let mut frames = Vec::with_capacity(items.len());
    for (request_index, item) in items.iter().enumerate() {
        let application =
            resolve_checked_node(checked_node_keys(checked), item.node(), request_index)?.clone();
        if !partition.includes(request_index) {
            frames.push((application, None));
            continue;
        }
        let application_occurrence =
            contract_occurrence(checked, item.occurrence(), request_index)?;
        let conversion = item
            .conversion_context()
            .map(|occurrence| contract_occurrence(checked, occurrence, request_index))
            .transpose()?;
        frames.push((application, Some((application_occurrence, conversion))));
    }
    let projection = project()?;
    let mut roots = Vec::new();
    let mut positions = Vec::new();
    let mut result_selections = Vec::with_capacity(items.len());
    for (request_index, (application, selection)) in frames.into_iter().enumerate() {
        let Some((application_occurrence, conversion)) = selection else {
            roots.push(application.clone());
            positions.push(cg::ContractRequestPosition::Excluded {
                node_id: application,
            });
            result_selections.push(cg::ContractDriverResultSelection::NotApplicable);
            continue;
        };
        let result_selection = cg::ContractDriverResultSelection::OwnResult {
            application: application_occurrence,
            conversion: conversion.clone(),
        };
        roots.push(application.clone());
        positions.push(cg::ContractRequestPosition::DriverItem {
            node_id: application,
            result_selection: result_selection.clone(),
        });
        result_selections.push(result_selection);
        if let Some(conversion) = conversion {
            roots.push(conversion.node_id.clone());
            positions.push(cg::ContractRequestPosition::ContextRoot {
                node_id: conversion.node_id,
            });
        }
        // FR-020: one guard root per path guard, outermost first, inside this
        // item's own context span; a guard shared by two items is rooted in each.
        if let Some(requirement) = &projection.requirements[request_index] {
            for guard in &requirement.path_condition {
                roots.push(guard.occurrence.node_id.clone());
                positions.push(cg::ContractRequestPosition::ContextRoot {
                    node_id: guard.occurrence.node_id.clone(),
                });
            }
        }
    }
    let lowered = checked
        .lower(
            &roots,
            &cg::routed_contract_lowering_profile(),
            bounds,
            storage,
        )
        .map_err(DriverRefusal::LoweringStopped)?;
    let Some(contract_package) = lowered.package.wire().cloned() else {
        if let Some(filament_contract_model::CompleteLoweringRecordV2::Failed {
            limit_kind,
            limit,
            consumed,
            ..
        }) = lowered.records.iter().find(|record| {
            matches!(
                record,
                filament_contract_model::CompleteLoweringRecordV2::Failed { .. }
            )
        }) {
            return Err(DriverRefusal::LoweringLimit {
                limit_kind: *limit_kind,
                limit: *limit,
                consumed: *consumed,
            });
        }
        return Err(DriverRefusal::Fault(
            DriverFault::ContractLoweringIncomplete,
        ));
    };
    Ok(LoweredDriverRequest {
        contract_package,
        positions,
        result_selections,
        requirements: projection.requirements,
        records: projection.records,
    })
}

fn contract_occurrence(
    checked: &CheckedPackageV2,
    occurrence: &filament_semantic_value::provenance::OccurrenceKey,
    request_index: usize,
) -> Result<filament_contract_model::ContractOccurrenceKeyV1, DriverRefusal> {
    let node_id =
        resolve_checked_node(checked_node_keys(checked), occurrence.node(), request_index)?.clone();
    let role = occurrence_role(occurrence.origin().role().as_str()).ok_or_else(|| {
        DriverRefusal::Fault(DriverFault::UnknownOccurrenceRole {
            role: occurrence.origin().role().as_str().to_owned(),
        })
    })?;
    Ok(filament_contract_model::ContractOccurrenceKeyV1 {
        node_id,
        role,
        ordinal: occurrence.origin().ordinal(),
    })
}

#[cfg(test)]
mod scalar_receipt_tests {
    use super::{driver_entries_match, fsl_limit_fields_match, native_storage_matches};
    use filament_contract_codegen::Artifact;
    use ix_trace_rs::trace;

    #[test]
    fn every_value_limit_is_checked_against_the_retained_fsl_value() {
        fn different_in_range(value: u64) -> u64 {
            if value == u64::MAX {
                value - 1
            } else {
                value + 1
            }
        }

        let retained = fsl_foundation::setting::default_value_limits();
        assert!(fsl_limit_fields_match(&retained, &retained));
        for field in 0..8 {
            let mut changed = retained;
            match field {
                0 => changed.integer_bits = different_in_range(changed.integer_bits),
                1 => changed.decimal_digits = different_in_range(changed.decimal_digits),
                2 => changed.scale_expansion = different_in_range(changed.scale_expansion),
                3 => changed.text_input_bytes = different_in_range(changed.text_input_bytes),
                4 => changed.text_scalars = different_in_range(changed.text_scalars),
                5 => changed.normalized_scalars = different_in_range(changed.normalized_scalars),
                6 => changed.unit_edges = different_in_range(changed.unit_edges),
                7 => changed.value_occurrences = different_in_range(changed.value_occurrences),
                _ => unreachable!("loop ranges over the eight value limits"),
            }
            assert!(!fsl_limit_fields_match(&changed, &retained));
        }
    }

    #[test]
    #[trace("FR-009-AC-12")]
    fn native_receipt_storage_uses_the_effective_request_ceiling() {
        assert!(native_storage_matches(64, 64));
        assert!(
            !native_storage_matches(64, 32),
            "a receipt measured against the scalar ceiling must be refused when import is stricter"
        );
        assert!(
            !native_storage_matches(32, 64),
            "the receipt must retain the actual shared request ceiling"
        );
    }

    #[test]
    fn native_receipt_driver_entries_must_match_retained_bytes() {
        let artifacts = [
            Artifact::new("Cargo.toml", "[package]"),
            Artifact::new("src/lib.rs", "oracle source"),
        ];
        let staged = vec![
            ("Cargo.toml".to_owned(), b"[package]".to_vec()),
            (
                "kani-obligations/example.json".to_owned(),
                b"record".to_vec(),
            ),
            ("src/lib.rs".to_owned(), b"harness source".to_vec()),
            (
                "src/oracle-artifacts-lib.rs".to_owned(),
                b"oracle source".to_vec(),
            ),
        ];
        assert!(driver_entries_match(
            &staged,
            &artifacts,
            "harness source",
            "kani-obligations/example.json",
            "record",
        ));

        let mut changed = staged.clone();
        changed[3].1.push(b'!');
        assert!(!driver_entries_match(
            &changed,
            &artifacts,
            "harness source",
            "kani-obligations/example.json",
            "record",
        ));
    }
}

/// Both routes lower through `lower_driver_request_with`, so one test of its
/// order covers the source route (`drive`) and the generate package route.
#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod lowering_order_tests {
    use super::*;
    use filament_contract_codegen::ProofCeilings;
    use std::cell::Cell;
    use std::num::NonZeroU64;

    fn owners() -> (filament_exact::Bounds, filament_exact::StorageBudget) {
        let cancel = Cancel::new();
        import_owners(&SpineLimits::default().imports, &cancel)
    }

    fn driven_unit() -> Driven<'static> {
        let source = "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"filament.value.complete/v1\";\n\
             function inc using v(x: Int[0, 9]): Int[0, 10] pure { x + 1 }\n";
        let packages = fsl_model_intake::ModelPackageInput::new();
        let registry = crate::build_registry(&[crate::ProviderManifest {
            identity: "kani".to_owned(),
            advertises: vec![(
                Some("value-validity".to_owned()),
                Some("bounded".to_owned()),
            )],
            domains: Some(vec!["integer".to_owned()]),
            bounds: None,
            fairness_kinds: None,
            wire: None,
        }])
        .expect("the Kani provider registers");
        drive(
            &crate::FslCg,
            CompileInput {
                source: SourceIdentity::new("agent-ix", "qsl-4100"),
                package_name: "lowering-order",
                path: "lowering-order.native",
                bytes: source.as_bytes(),
                packages: &packages,
                limits: SpineLimits::default(),
                cancel: Cancel::new(),
            },
            &registry,
            None,
            GenerationInput {
                kani: Some(KaniInput {
                    ceilings: ProofCeilings {
                        memory_bytes: NonZeroU64::new(1 << 30).expect("positive limit"),
                        wall_clock: std::time::Duration::from_secs(60),
                    },
                    subject_path: "crate::subject",
                    unwind: 3,
                }),
                scalar_execution: None,
            },
        )
        .expect("the unit drives")
    }

    /// An item's own FR-001 checks refuse before the requirement projection
    /// runs; with a valid item the projection runs next, once.
    #[test]
    fn an_items_own_checks_run_before_the_requirement_projection() {
        let driven = driven_unit();
        let item = driven.request_items.first().expect("one request item");
        let partition = ExportPartition {
            bound_indices: vec![0],
            item_refusals: Vec::new(),
        };
        let projected = Cell::new(0_usize);
        let project = || {
            projected.set(projected.get() + 1);
            Err(DriverRefusal::Fault(
                DriverFault::ContractLoweringIncomplete,
            ))
        };

        let (fixture_bounds, fixture_storage) = owners();
        let mut parts = item
            .parts(&fixture_bounds, &fixture_storage)
            .expect("the real request item copies within fixture owners");
        parts.occurrence = OccurrenceKey::new(
            filament_exact::NodeKey::construct(
                "missing".to_owned(),
                vec![filament_exact::PathSegment::Text("n".to_owned())],
                0,
                &fixture_bounds,
                &fixture_storage,
            )
            .expect("a fixture key"),
            parts.occurrence.origin().clone(),
        );
        let bad = RequirementItem::from_parts(parts, item.candidates().clone());
        let (bounds, storage) = owners();
        let refusal = lower_driver_request_with(
            &driven.checked,
            &[bad],
            &partition,
            &bounds,
            &storage,
            project,
        )
        .err()
        .expect("the item's own node is unknown");
        assert!(
            matches!(
                refusal,
                DriverRefusal::Fault(DriverFault::UnknownNode {
                    request_index: 0,
                    ..
                })
            ),
            "{refusal:?}"
        );
        assert_eq!(
            projected.get(),
            0,
            "the projection ran before the item check"
        );

        let (bounds, storage) = owners();
        let refusal = lower_driver_request_with(
            &driven.checked,
            std::slice::from_ref(item),
            &partition,
            &bounds,
            &storage,
            project,
        )
        .err()
        .expect("the projection's own refusal is returned");
        assert!(
            matches!(
                refusal,
                DriverRefusal::Fault(DriverFault::ContractLoweringIncomplete)
            ),
            "{refusal:?}"
        );
        assert_eq!(projected.get(), 1);
    }
}

// IR-1530: the paired proof/native runner is a second Kani launch; it is gated by the same
// tractability decision as the provider path. No test here launches Kani.
#[cfg(test)]
mod scalar_native_tractability_tests {
    use super::*;
    use filament_contract_codegen::ProofCeilings;
    use filament_exact::{Integer, Value};
    use fsl_replay_spine::spine::CallArgument;
    use ix_trace_rs::trace;
    use std::num::NonZeroU64;

    struct ScalarFixture {
        source: String,
        packages: fsl_model_intake::ModelPackageInput,
        call: Call,
        environment: ObjectEnvironment,
        installation: KaniInstallation,
    }

    impl ScalarFixture {
        fn new() -> Self {
            let source = format!(
                "language \"ix:native\" edition \"1-draft\";\nprofile v = \"{}\";\n\
             function inc using v(x: Int[0, 9]): Int[0, 10] pure {{ x + 1 }}\n",
                "filament.value.complete/v1"
            );
            Self {
                source,
                packages: fsl_model_intake::ModelPackageInput::new(),
                call: Call {
                    function: "inc".to_owned(),
                    arguments: vec![CallArgument {
                        parameter: "x".to_owned(),
                        value: Value::Integer(Integer::from(4_i64)),
                    }],
                    wire_arguments: Vec::new(),
                    canonical_values: false,
                    snapshot: None,
                    accounting: fsl_foundation::setting::default_value_limits(),
                    storage: Default::default(),
                    supplied: Default::default(),
                    backend: Default::default(),
                    clocks: Default::default(),
                    live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
                },
                environment: ObjectEnvironment::default(),
                installation: KaniInstallation::new("/nonexistent/cargo-kani"),
            }
        }

        fn drive(
            &self,
            upstream: &impl crate::Upstream,
            execute_native: bool,
        ) -> Result<Driven<'_>, DriverRefusal> {
            let registry = crate::build_registry(&[crate::ProviderManifest {
                identity: "kani".to_owned(),
                advertises: vec![(
                    Some("value-validity".to_owned()),
                    Some("bounded".to_owned()),
                )],
                domains: Some(vec!["integer".to_owned()]),
                bounds: None,
                fairness_kinds: None,
                wire: None,
            }])
            .expect("the Kani provider registers");
            let scalar_execution = ScalarExecutionInput {
                call: &self.call,
                replay_limits: fsl_replay_base::bounds::ReplayLimits::default(),
                environment: &self.environment,
                native: Some(ScalarNativeInput {
                    installation: &self.installation,
                    target_directory: Path::new("/nonexistent/target"),
                }),
            };
            drive(
                upstream,
                CompileInput {
                    source: SourceIdentity::new("agent-ix", "ir-1530"),
                    package_name: "native-tractability",
                    path: "native-tractability.native",
                    bytes: self.source.as_bytes(),
                    packages: &self.packages,
                    limits: SpineLimits::default(),
                    cancel: Cancel::new(),
                },
                &registry,
                None,
                GenerationInput {
                    kani: Some(KaniInput {
                        ceilings: ProofCeilings {
                            memory_bytes: NonZeroU64::new(1 << 30).expect("positive limit"),
                            wall_clock: std::time::Duration::from_secs(60),
                        },
                        subject_path: "crate::subject",
                        unwind: 3,
                    }),
                    scalar_execution: execute_native.then_some(scalar_execution),
                },
            )
        }
    }

    fn run(upstream: &impl crate::Upstream) -> Result<(), DriverRefusal> {
        ScalarFixture::new().drive(upstream, true).map(|_| ())
    }

    /// A general-route scalar harness is refused with CG's typed row before the paired runner
    /// launches. The launcher does not exist: a launch attempt would be a `ScalarNative` error.
    #[trace("TC-016", "FR-009-AC-26")]
    #[test]
    fn general_route_scalar_with_stale_evidence_is_refused_before_the_paired_native_run() {
        let refusal = run(&crate::FslCg).expect_err("the general route is not tractable");
        let DriverRefusal::ScalarStaleTractabilityEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        } = &refusal
        else {
            panic!("expected stale evidence refusal, got {refusal:?}");
        };
        assert!(!harness_path.is_empty());
        assert_eq!(evidence.evidence_row.route, cg::IntegerRoute::General);
        assert_eq!(current_generator_version, cg::GENERATOR_VERSION);
        assert_eq!(*current_kernel_version, cg::KERNEL_VERSION);
        assert_eq!(
            refusal.code(),
            fsl_foundation::Code::StaleDependency.as_str()
        );
        assert_eq!(refusal.stage(), crate::DriverStage::Replay);
        assert_eq!(refusal.kind(), crate::OutcomeKind::Refused);
    }

    /// A current matching `not_tractable` row still refuses at the paired-run boundary. The
    /// same decision helper is called immediately before the native runner in production.
    #[trace("TC-016", "FR-009-AC-26")]
    #[test]
    fn general_route_scalar_with_current_evidence_is_refused_before_the_paired_native_run() {
        let fixture = ScalarFixture::new();
        let driven = fixture
            .drive(&crate::FslCg, false)
            .expect("generation succeeds");
        let generated = driven
            .generation
            .items
            .first()
            .expect("generation returns one routed item");
        let cg::KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &generated.output
        else {
            panic!("generated fixture carries a Kani harness");
        };
        let mut row = cg::TractabilityTable::shipped_general_route_scalar()
            .expect("the shipped row loads")
            .rows()[0]
            .clone();
        row.generator_version = cg::GENERATOR_VERSION.to_owned();
        row.kernel_version = cg::KERNEL_VERSION;
        let expected_row = row.clone();
        let table = cg::TractabilityTable::from_rows(vec![row]);
        let refusal =
            refuse_scalar_if_not_tractable(&cg::KaniExecutableHarness::Scalar(harness), &table)
                .expect_err("a current matching row refuses before the paired runner");
        let DriverRefusal::ScalarNotTractable { refusal, .. } = refusal else {
            panic!("expected current not-tractable refusal, got {refusal:?}");
        };
        assert!(matches!(
            refusal.as_ref(),
            cg::UnsupportedObligation::V2ClauseNotTractable {
                operation_identity,
                width_bits: 4,
                route: cg::IntegerRoute::General,
                row,
                ..
            } if operation_identity == &harness.identity.operation_identity && row.as_ref() == &expected_row
        ));
    }

    /// A native-route harness is not refused by the general-route row: the paired runner is
    /// reached and refuses on the missing launcher with its own typed error.
    #[trace("TC-016", "FR-009-AC-26")]
    #[test]
    fn native_route_scalar_reaches_the_paired_native_run() {
        let refusal =
            run(&crate::upstream::NativeRouteFslCg).expect_err("the launcher does not exist");
        assert!(
            matches!(refusal, DriverRefusal::ScalarNative(_)),
            "{refusal:?}"
        );
    }
}

// The native runner's memory enforcement requires Linux procfs.
#[cfg(all(test, target_os = "linux"))]
mod native_receipt_integration_tests {
    use super::*;
    use filament_contract_codegen::{KaniInstallation, ProofCeilings};
    use filament_exact::{Integer, Value};
    use fsl_replay_spine::spine::CallArgument;
    use ix_trace_rs::trace;
    use std::io::Write as _;
    use std::num::NonZeroU64;
    use std::path::PathBuf;

    struct NativeTargetDirectory {
        path: PathBuf,
        lock_path: PathBuf,
    }

    impl NativeTargetDirectory {
        fn new() -> Self {
            let executable = std::env::current_exe().expect("the test executable has a path");
            let target_root = executable
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .expect("the test executable resides under Cargo's target directory");
            let path = target_root.join("ir773-native-target");
            std::fs::create_dir_all(&path)
                .expect("the test owns its stable native target directory");

            // Keep Kani's compiled dependencies for sequential focused runs, but never let
            // concurrent runs mutate the same target. A hard-killed run leaves the marker;
            // remove it only after verifying that no run still owns this target.
            let lock_path = target_root.join("ir773-native-target.lock");
            let mut lock = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
                .expect("no other native receipt test owns the stable Kani target");
            writeln!(lock, "pid={}", std::process::id())
                .expect("the native target ownership marker is writable");
            Self { path, lock_path }
        }
    }

    impl Drop for NativeTargetDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.lock_path);
        }
    }

    /// This Kani-lane test obtains a genuine successful receipt through the
    /// production driver call, then checks the driver's L0 comparison against
    /// a distinct retained context.
    /// Trace: FR-009-AC-12, TC-016.
    #[test]
    #[trace("FR-009-AC-12")]
    #[ignore = "kani lane: paired proof/native execution uses the installed Kani backend"]
    fn successful_native_receipt_is_authenticated_against_retained_limits() {
        let source = format!(
            "language \"ix:native\" edition \"1-draft\";\nprofile v = \"{}\";\n\
             function inc using v(x: Int[4, 4]): Int[5, 5] pure {{ x + 1 }}\n",
            "filament.value.complete/v1"
        );
        let packages = fsl_model_intake::ModelPackageInput::new();
        let cancel = Cancel::new();
        let call = Call {
            function: "inc".to_owned(),
            arguments: vec![CallArgument {
                parameter: "x".to_owned(),
                value: Value::Integer(Integer::from(4_i64)),
            }],
            wire_arguments: Vec::new(),
            canonical_values: false,
            snapshot: None,
            accounting: fsl_foundation::setting::default_value_limits(),
            storage: Default::default(),
            supplied: Default::default(),
            backend: Default::default(),
            clocks: Default::default(),
            live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
        };
        let environment = ObjectEnvironment::default();
        let installation = KaniInstallation::discover().expect("cargo-kani is installed");
        let target_directory = NativeTargetDirectory::new();
        let registry = crate::build_registry(&[crate::ProviderManifest {
            identity: "kani".to_owned(),
            advertises: vec![(
                Some("value-validity".to_owned()),
                Some("bounded".to_owned()),
            )],
            domains: Some(vec!["integer".to_owned()]),
            bounds: None,
            fairness_kinds: None,
            wire: None,
        }])
        .expect("the Kani provider registers");
        let generation = GenerationInput {
            kani: Some(KaniInput {
                ceilings: ProofCeilings {
                    memory_bytes: NonZeroU64::new(16 * 1024 * 1024 * 1024).expect("positive limit"),
                    wall_clock: std::time::Duration::from_secs(600),
                },
                subject_path: "crate::subject",
                unwind: 3,
            }),
            scalar_execution: Some(ScalarExecutionInput {
                call: &call,
                replay_limits: fsl_replay_base::bounds::ReplayLimits::default(),
                environment: &environment,
                native: Some(ScalarNativeInput {
                    installation: &installation,
                    target_directory: &target_directory.path,
                }),
            }),
        };
        // The general `rt::Integer` route times out at 600 s on this form (IR-1530 measured
        // not-tractable row), so the receipt path is proven on the native-integer route.
        let driven = drive(
            &crate::upstream::NativeRouteFslCg,
            CompileInput {
                source: SourceIdentity::new("agent-ix", "ir-773"),
                package_name: "native-receipt",
                path: "native-receipt.native",
                bytes: source.as_bytes(),
                packages: &packages,
                limits: {
                    let mut limits = SpineLimits::default();
                    limits.imports.storage = 8 << 20;
                    limits
                },
                cancel: cancel.clone(),
            },
            &registry,
            None,
            generation,
        )
        .expect("native proof and receipt succeed");

        let execution = driven
            .scalar_executions()
            .first()
            .expect("the routed scalar was executed");
        let receipt = execution.receipt().expect("the native receipt is retained");
        assert_eq!(receipt.operands(), [4, 1]);
        assert!(
            execution.storage_bytes() < call.storage.builder_bytes,
            "the request owner uses the stricter import storage ceiling"
        );
        assert!(native_limits_match(
            receipt,
            &call.accounting,
            execution.storage_bytes(),
        ));
        let native_value = match receipt.native_outcome() {
            filament_exact::Outcome::Completed(value) => value,
            filament_exact::Outcome::Stopped(stop) => {
                panic!("the native outcome stopped: {stop:?}")
            }
        };
        assert_eq!(native_value, &Integer::from(5_i64));
        let mut changed_artifacts = driven
            .generation()
            .oracle_artifacts
            .as_ref()
            .expect("the routed generation retains its oracle artifacts")
            .clone();
        let changed = changed_artifacts
            .first_mut()
            .expect("the generated oracle package is non-empty");
        changed.contents.push('!');
        assert!(!receipt_driver_bytes_match(
            receipt.staged_entries(),
            &changed_artifacts,
            match &driven.generation().items[0].output {
                cg::KindOutput::Kani {
                    harness: Some(harness),
                    ..
                } => harness,
                _ => panic!("the routed scalar generated a Kani harness"),
            }
        ));

        let mut different_original_limits = call.accounting;
        different_original_limits.integer_bits -= 1;
        let harness = match &driven.generation().items[0].output {
            cg::KindOutput::Kani {
                harness: Some(harness),
                ..
            } => harness,
            _ => panic!("the routed scalar generated a Kani harness"),
        };
        let artifacts = driven
            .generation()
            .oracle_artifacts
            .as_deref()
            .expect("the routed generation retains its oracle artifacts");
        let refusal = verify_native_receipt(
            receipt,
            artifacts,
            harness,
            execution.operands().values().as_slice(),
            different_original_limits,
            execution.storage_bytes(),
        )
        .expect_err("a successful L1 receipt cannot be accepted against retained L0");
        assert_eq!(refusal.stage(), crate::DriverStage::Replay);
        assert_eq!(refusal.code(), "runtime_invariant");
        assert_eq!(refusal.kind(), crate::OutcomeKind::Fault);
        assert!(matches!(
            refusal,
            DriverRefusal::Fault(DriverFault::NativeExecutionLimitsMismatch)
        ));
    }
}

/// Convert every FSL-registered provider's projected descriptor to its CG
/// kind, preserving FSL's admitted provider origin.
fn convert_backends(
    upstream: &impl Upstream,
    registry: &Registry,
    descriptors: &[cg::NegotiationDescriptor],
) -> Result<BTreeMap<BackendId, BackendKind>, DriverRefusal> {
    let mut kinds = BTreeMap::new();
    let mut unconverted = Vec::new();
    for fsl_descriptor in registry.descriptors() {
        let id = fsl_descriptor.id();
        let descriptor = descriptors
            .iter()
            .find(|descriptor| descriptor.identity() == id.as_str())
            .ok_or(DriverRefusal::Fault(DriverFault::AdmittedManifestMissing))?;
        match upstream.backend_kind(descriptor) {
            Some(kind) => {
                kinds.insert(id.clone(), kind);
            }
            None => unconverted.push(id.clone()),
        }
    }
    if unconverted.is_empty() {
        Ok(kinds)
    } else {
        unconverted.sort_by(|a, b| a.as_str().as_bytes().cmp(b.as_str().as_bytes()));
        Err(DriverRefusal::UnknownBackend {
            backends: unconverted,
        })
    }
}

/// The FR-331 envelope CG negotiates over, and each item's candidates as
/// `items_from_requirements` computed them against the registry for `named`.
/// Types cross as their wire spellings (ADR-013 T-7).
struct PreparedEnvelope {
    envelope: cg::BackendProviderEnvelope,
    candidate_sets: Vec<Vec<Candidate>>,
    generation_descriptors: Vec<cg::NegotiationDescriptor>,
}

fn envelope(
    registry: &Registry,
    manifests: &[crate::ProviderManifest],
    checked: &Arc<CheckedPackageV2>,
    items: &[RequirementItem],
    partition: &ExportPartition,
    named_backends: &[Option<BackendId>],
    lowered: &LoweredDriverRequest,
) -> Result<PreparedEnvelope, DriverRefusal> {
    let manifest = registry
        .descriptors()
        .map(|descriptor| {
            let retained = manifests
                .iter()
                .find(|manifest| manifest.identity == descriptor.id().as_str())
                .ok_or(DriverRefusal::Fault(DriverFault::AdmittedManifestMissing))?;
            project_descriptor(descriptor, retained.bounds.as_ref())
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut request_items = Vec::with_capacity(items.len());
    let mut candidate_sets = Vec::with_capacity(items.len());
    for (request_index, item) in items.iter().enumerate() {
        if !partition.includes(request_index) {
            candidate_sets.push(Vec::new());
            continue;
        }
        let extent = Some(cg_extent(item));
        let label = fsl_semantics_check::check::capability_wire(item.kind());
        let kind = cg::CapabilityKind::from_label(label).map_or_else(
            || cg::RequestedKind::Unknown(label.to_owned()),
            cg::RequestedKind::Known,
        );
        let (candidates, set, evidence) = match item.candidates() {
            CandidateOutcome::Candidates(set) => (
                cg::Candidates::Set(set.candidates().to_vec()),
                set.candidates().to_vec(),
                set.evidence().and_then(cg_evidence),
            ),
            CandidateOutcome::UnknownBackend(id) => (
                cg::Candidates::UnknownBackend(id.as_str().to_owned()),
                Vec::new(),
                None,
            ),
        };
        candidate_sets.push(set);
        let kani_form = project_kani_form(
            checked,
            item.node(),
            item.occurrence(),
            request_index,
            lowered,
        )?;
        request_items.push(cg::RequestItem {
            kind,
            extent,
            named_backend: named_backends
                .get(request_index)
                .and_then(Option::as_ref)
                .map(|id| id.as_str().to_owned()),
            candidates,
            kani_input: Some(cg::KaniRequestInput::Projected(kani_form)),
            requirements: cg::ItemRequirements {
                evidence,
                ..cg::ItemRequirements::default()
            },
        });
    }

    let generation_descriptors = manifest.clone();
    Ok(PreparedEnvelope {
        envelope: cg::BackendProviderEnvelope {
            contract_version: cg::BACKEND_PROVIDER_CONTRACT.to_owned(),
            capability_vocabulary: cg::CAPABILITY_VOCABULARY.to_owned(),
            manifest,
            items: request_items,
        },
        candidate_sets,
        generation_descriptors,
    })
}

/// Project the admitted checked node selected by FSL into CG's typed Kani
/// source form. The form is source evidence, never a driver classification.
///
/// The node and the occurrence select the form together (FSpec FR-484
/// "Forms"): a Boolean `expression` node at a `claim` or `declaration`
/// occurrence, such as a Boolean function's body root, is a value clause;
/// every other item, including a scalar operation at its `expression`
/// occurrence, a temporal clause and a state clause, keeps the scalar form.
#[implements("FSpec-FR-834-AC-6")]
fn project_kani_form(
    checked: &Arc<CheckedPackageV2>,
    node: &filament_exact::NodeKey,
    occurrence: &OccurrenceKey,
    request_index: usize,
    lowered: &LoweredDriverRequest,
) -> Result<cg::KaniForm, DriverRefusal> {
    use filament_contract_model::CheckedOccurrence;
    let selected = resolve_checked_node(checked_node_keys(checked), node, request_index)?;
    let is_expression =
        checked.resolved_graph().nodes.iter().any(|candidate| {
            &candidate.node_id == selected && &*candidate.node_tag == "expression"
        });
    if let Some(role) = value_clause_role(occurrence.origin().role().as_str(), is_expression) {
        return Ok(cg::KaniForm::V2ValueClause {
            package: Arc::clone(checked),
            node_id: selected.clone(),
            occurrence: CheckedOccurrence {
                role,
                ordinal: occurrence.origin().ordinal(),
            },
        });
    }
    Ok(cg::KaniForm::V2ScalarClaim {
        package: Arc::clone(checked),
        contract: Box::new(lowered.contract_package.clone()),
        positions: lowered.positions.clone(),
        request_index,
        node_id: selected.clone(),
    })
}

/// The occurrence role that makes an `expression` node a value clause: a
/// `claim` or `declaration` occurrence. Any other role, and any node that is
/// not an `expression` (a temporal or state clause), keeps the scalar form.
fn value_clause_role(
    role: &str,
    is_expression: bool,
) -> Option<filament_contract_model::CheckedOccurrenceRole> {
    use filament_contract_model::CheckedOccurrenceRole;
    match (role, is_expression) {
        ("claim", true) => Some(CheckedOccurrenceRole::Claim),
        ("declaration", true) => Some(CheckedOccurrenceRole::Declaration),
        _ => None,
    }
}

#[cfg(test)]
mod value_clause_role_tests {
    use super::value_clause_role;
    use filament_contract_model::CheckedOccurrenceRole;

    /// FR-484 "Forms": the occurrence selects the form together with the
    /// node. One expression node is a value clause at a declaration (or claim)
    /// occurrence and a scalar claim at its expression occurrence; a node
    /// that is not an expression (a temporal clause) never becomes a value
    /// clause, so it stays under the scalar form's `NoFiniteEncoding{temporal}`
    /// refusal.
    #[test]
    fn the_same_node_selects_the_form_by_occurrence_role() {
        assert_eq!(
            value_clause_role("declaration", true),
            Some(CheckedOccurrenceRole::Declaration)
        );
        assert_eq!(
            value_clause_role("claim", true),
            Some(CheckedOccurrenceRole::Claim)
        );
        assert_eq!(value_clause_role("expression", true), None);
        assert_eq!(value_clause_role("claim", false), None);
        assert_eq!(value_clause_role("declaration", false), None);
    }
}

fn resolve_checked_node<'a>(
    nodes: impl Iterator<Item = (&'a CheckedNodeId, &'a CheckedNodeId)>,
    node: &filament_exact::NodeKey,
    request_index: usize,
) -> Result<&'a CheckedNodeId, DriverRefusal> {
    select_node(nodes, node).map_err(|lookup| {
        DriverRefusal::Fault(match lookup {
            NodeLookup::Unknown => DriverFault::UnknownNode {
                request_index,
                node: node.clone(),
            },
            NodeLookup::Ambiguous => DriverFault::AmbiguousNode {
                request_index,
                node: node.clone(),
            },
        })
    })
}

/// Compare the owners' borrowed structural forms without constructing another source graph.
fn structural_key_matches(id: &CheckedNodeId, key: &filament_exact::NodeKey) -> bool {
    use filament_contract_model::CheckedNodePathSegment;
    use filament_exact::PathSegmentView;

    let mut pending = vec![(id, key.view())];
    while let Some((id, key)) = pending.pop() {
        if id.package.as_ref() != key.package() || id.ordinal != key.ordinal() {
            return false;
        }
        let mut path = key.path();
        for segment in &id.path {
            match segment {
                CheckedNodePathSegment::Name(name) => {
                    let Some(PathSegmentView::Text(text)) = path.next() else {
                        return false;
                    };
                    if name.as_ref() != text {
                        return false;
                    }
                }
                CheckedNodePathSegment::Node(node) => {
                    let Some(PathSegmentView::Node(child)) = path.next() else {
                        return false;
                    };
                    pending.push((node.as_ref(), child));
                }
                CheckedNodePathSegment::Index(_)
                | CheckedNodePathSegment::Operand(_)
                | CheckedNodePathSegment::Dependency { .. } => return false,
            }
        }
        if path.next().is_some() {
            return false;
        }
    }
    true
}

/// Project one FSL registry descriptor to CG's FR-331 envelope descriptor.
///
/// FSL layer R owns provider origin; this conversion copies its closed
/// vocabulary exhaustively without inferring it from the backend identity or
/// provider bytes (FSL ADR-029 PV-1, CG FR-019-AC-15).
fn project_descriptor(
    descriptor: &fsl_route::BackendDescriptor,
    bounds: Option<&BTreeMap<String, u64>>,
) -> Result<cg::NegotiationDescriptor, DriverRefusal> {
    let mut projected: cg::NegotiationDescriptor = descriptor.clone().into();
    projected.bounds = bounds.cloned();
    Ok(projected)
}

/// The item's FR-290 evidence value as CG reads it; `None` when the item
/// names none, so negotiation refuses it as `absent-evidence-kind`.
fn cg_evidence(evidence: &fsl_route::ItemEvidence) -> Option<cg::RequestedEvidence> {
    match evidence {
        fsl_route::ItemEvidence::Absent => None,
        fsl_route::ItemEvidence::Unknown(label) => {
            Some(cg::RequestedEvidence::Unknown(label.clone()))
        }
        fsl_route::ItemEvidence::Kind(kind) => Some(cg::RequestedEvidence::Known(*kind)),
    }
}

#[cfg(test)]
mod kani_form_projection_tests {
    use filament_contract_model::CheckedNodeId;
    use filament_exact::{Bounds, Cancel, NodeKey, PathSegment, StorageBudget, StorageClass};
    use ix_trace_rs::trace;

    use super::resolve_checked_node;
    use crate::{DriverFault, DriverRefusal, DriverStage, OutcomeKind};

    fn owners() -> (Bounds, StorageBudget) {
        (
            Bounds::new(
                fsl_foundation::setting::default_value_limits(),
                Cancel::new(),
            ),
            StorageBudget::new(StorageClass::Workspace, 4096),
        )
    }

    fn key(name: &str, ordinal: u64) -> NodeKey {
        let (bounds, storage) = owners();
        NodeKey::construct(
            "pkg".to_owned(),
            vec![PathSegment::Text(name.to_owned())],
            ordinal,
            &bounds,
            &storage,
        )
        .expect("a fixture key is admissible")
    }

    fn checked(key: &NodeKey) -> CheckedNodeId {
        let (bounds, storage) = owners();
        serde_json::from_value(
            fsl_foundation::node_wire::node_key_to_json(key, &bounds, &storage)
                .expect("the key encodes"),
        )
        .expect("the wire form is a checked node identity")
    }

    /// Trace: FR-001-AC-12, TC-006.
    #[test]
    fn selected_node_key_resolves_to_its_exact_checked_identity() {
        let wanted = key("a", 0);
        let nodes = [checked(&key("a", 1)), checked(&wanted)];

        let resolved = resolve_checked_node(nodes.iter().map(|id| (id, id)), &wanted, 3)
            .expect("the admitted package holds one exact match");

        assert_eq!(resolved, &nodes[1]);
    }

    #[trace("TC-006", "FR-001-AC-12")]
    #[test]
    fn indexed_wire_id_is_selected_by_its_resolved_operand_key() {
        use filament_contract_model::CheckedNodePathSegment;
        use std::sync::Arc;

        let child = key("operand", 0);
        let other_child = key("operand", 1);
        let (bounds, storage) = owners();
        let wanted = NodeKey::construct(
            "pkg".to_owned(),
            vec![PathSegment::Node(child.clone())],
            0,
            &bounds,
            &storage,
        )
        .expect("a nested source key is valid");
        let resolved = |child: &NodeKey| CheckedNodeId {
            package: "pkg".into(),
            path: vec![CheckedNodePathSegment::Node(Arc::new(checked(child)))],
            ordinal: 0,
        };
        let wire = |index| CheckedNodeId {
            package: "pkg".into(),
            path: vec![CheckedNodePathSegment::Index(index)],
            ordinal: 0,
        };
        let ids = [wire(3), wire(8)];
        let keys = [resolved(&other_child), resolved(&child)];
        let selected = resolve_checked_node(ids.iter().zip(keys.iter()), &wanted, 0)
            .expect("resolved operands select the admitted graph-local ID");
        assert!(std::ptr::eq(selected, &ids[1]));
        assert_ne!(
            selected, &keys[1],
            "wire identity remains in the admitted frame"
        );
    }

    /// Trace: FR-001-AC-12, TC-006.
    #[test]
    fn missing_node_key_returns_a_typed_internal_fault() {
        let wanted = key("a", 0);
        let nodes: [CheckedNodeId; 0] = [];

        let refusal = resolve_checked_node(nodes.iter().map(|id| (id, id)), &wanted, 4)
            .expect_err("a missing node cannot be guessed");

        assert!(matches!(
            &refusal,
            DriverRefusal::Fault(DriverFault::UnknownNode {
                request_index: 4,
                node,
            }) if node == &wanted
        ));
        assert_eq!(refusal.stage(), DriverStage::Generation);
        assert_eq!(refusal.kind(), OutcomeKind::Fault);
        assert_eq!(refusal.code(), "runtime_invariant");
    }

    /// Trace: FR-001-AC-12, TC-006.
    #[test]
    fn an_identity_present_twice_refuses_as_ambiguous() {
        let wanted = key("a", 0);
        let nodes = [checked(&wanted), checked(&wanted)];

        let refusal = resolve_checked_node(nodes.iter().map(|id| (id, id)), &wanted, 5)
            .expect_err("two checked identities with one key are ambiguous");

        assert!(matches!(
            &refusal,
            DriverRefusal::Fault(DriverFault::AmbiguousNode {
                request_index: 5,
                node,
            }) if node == &wanted
        ));
        assert_eq!(refusal.stage(), DriverStage::Generation);
        assert_eq!(refusal.kind(), OutcomeKind::Fault);
        assert_eq!(refusal.code(), "runtime_invariant");
    }
}

/// The routing step over the `supported` settlements only.
fn route_supported(
    upstream: &impl Upstream,
    settlements: &[ContractItemSettlement],
    candidate_sets: &[Vec<Candidate>],
    kinds: &BTreeMap<BackendId, BackendKind>,
) -> Result<Vec<Routed>, DriverRefusal> {
    let mut indexes = Vec::new();
    let mut dispositions = Vec::new();
    for settlement in settlements {
        let Some(cg::ItemSettlement { disposition, .. }) = settlement.backend.as_ref() else {
            continue;
        };
        let cg::SettlementDisposition::Supported { backend } = &disposition else {
            continue;
        };
        let index = settlement.request_index;
        let candidate_is_admitted = candidate_sets
            .get(index)
            .is_some_and(|set| set.iter().any(|c| c.id().as_str() == backend));
        if !candidate_is_admitted {
            return Err(DriverRefusal::Fault(
                DriverFault::SupportedOutsideCandidates {
                    request_index: index,
                    backend: backend.clone(),
                },
            ));
        }
        indexes.push(index);
        dispositions.push(RouteDisposition::Supported(Candidate::new(BackendId::new(
            backend.clone(),
        ))));
    }
    if dispositions.is_empty() {
        return Ok(Vec::new());
    }
    let targets = upstream.route(&dispositions);
    if targets.len() != dispositions.len() {
        return Err(DriverRefusal::Fault(DriverFault::RoutingTarget));
    }
    indexes
        .into_iter()
        .zip(targets)
        .map(|(request_index, target)| {
            let candidate = target.ok_or(DriverRefusal::Fault(DriverFault::RoutingTarget))?;
            let kind = kinds
                .get(candidate.id())
                .ok_or(DriverRefusal::Fault(DriverFault::RoutingTarget))?
                .clone();
            Ok(Routed {
                request_index,
                candidate: candidate.clone(),
                kind,
            })
        })
        .collect()
}

fn cg_extent(item: &RequirementItem) -> cg::ExtentClassification {
    let extent = item.extent();
    let domains = item
        .unbounded()
        .iter()
        .map(|(domain, kind)| cg::ExtentDomain {
            domain: domain.clone(),
            kind: *kind,
        })
        .collect();
    match extent {
        ExtentClassification::Bounded => cg::ExtentClassification {
            extent: cg::Mode::Bounded,
            finite_bound_available: false,
            domains,
            bounds: Vec::new(),
        },
        ExtentClassification::Unbounded {
            finite_bound_available,
        } => cg::ExtentClassification {
            extent: cg::Mode::Unbounded,
            finite_bound_available,
            domains,
            bounds: Vec::new(),
        },
    }
}

#[cfg(test)]
mod origin_projection_tests {
    use filament_checked::model::capability::Capability;
    use fsl_foundation::BackendId;
    use fsl_route::{BackendDescriptor, Candidate, Mode, ProviderOrigin, Registry};
    use std::collections::{BTreeMap, BTreeSet};

    use filament_contract_codegen as cg;

    use super::project_descriptor;

    fn descriptor(origin: ProviderOrigin, identity: &str) -> BackendDescriptor {
        let candidate =
            Candidate::new(BackendId::from_wire(identity).expect("identity is nonempty"));
        let domains = ["integer"];
        fsl_route::descriptor_from_manifest(
            candidate,
            origin,
            fsl_route::ProviderParty::FirstParty,
            [(Some("value-validity"), Some("bounded"))],
            fsl_route::ManifestMembers {
                domains: Some(&domains),
                ..Default::default()
            },
        )
        .expect("FSL accepts the typed descriptor")
    }

    fn registry(origin: ProviderOrigin, identity: &str) -> Registry {
        let mut registry = Registry::new();
        registry
            .register(descriptor(origin, identity))
            .expect("one descriptor registers");
        registry
    }

    fn profiled_descriptor() -> BackendDescriptor {
        let candidate = Candidate::new(
            BackendId::from_wire("profiled-provider").expect("identity is nonempty"),
        );
        let evidence_kinds = ["exact"];
        let fairness = [
            fsl_route::FairnessLabel::Text("weak"),
            fsl_route::FairnessLabel::Text("strong"),
        ];
        let domains = ["integer"];
        fsl_route::descriptor_from_manifest(
            candidate,
            ProviderOrigin::Linked,
            fsl_route::ProviderParty::FirstParty,
            [
                (Some("temporal-satisfaction"), Some("unbounded")),
                (Some("probabilistic-satisfaction"), Some("bounded")),
            ],
            fsl_route::ManifestMembers {
                domains: Some(&domains),
                fairness_kinds: Some(fsl_route::FairnessKindsMember::List(&fairness)),
                evidence_kinds: Some(&evidence_kinds),
                ..Default::default()
            },
        )
        .expect("FSL accepts the typed descriptor")
        .with_dynamics(
            Some(BTreeSet::from([
                fsl_route::DynamicsKind::Discrete,
                fsl_route::DynamicsKind::Hybrid,
            ])),
            Some(fsl_route::SolverBounds {
                max_solver_steps: Some(10),
                max_solver_time: Some(5),
            }),
        )
        .expect("hybrid dynamics have finite solver bounds")
        .with_fairness_kinds([
            filament_semantic_value::fairness::FairnessKind::Weak,
            filament_semantic_value::fairness::FairnessKind::Strong,
        ])
        .with_state_graph_forms([
            fsl_route::StateGraphFormKind::Possible,
            fsl_route::StateGraphFormKind::AlwaysPossible,
            fsl_route::StateGraphFormKind::UniquePath,
        ])
        .with_reductions([
            fsl_foundation::ReductionKind::Symmetry,
            fsl_foundation::ReductionKind::PartialOrder,
            fsl_foundation::ReductionKind::StateConstraint,
        ])
    }

    /// Trace: FR-005-AC-5, TC-012.
    #[test]
    fn fsl_origins_project_exhaustively_without_changing_descriptor_members() {
        let linked_registry = registry(ProviderOrigin::Linked, "example-provider");
        let process_registry = registry(ProviderOrigin::Process, "example-provider");
        let linked_bounds = BTreeMap::from([("max_states".to_owned(), 8)]);
        let linked = project_descriptor(
            linked_registry
                .descriptors()
                .next()
                .expect("one linked descriptor"),
            Some(&linked_bounds),
        )
        .expect("linked projection succeeds");
        let process = project_descriptor(
            process_registry
                .descriptors()
                .next()
                .expect("one process descriptor"),
            None,
        )
        .expect("process projection succeeds");

        assert_eq!(linked.identity(), "example-provider");
        assert_eq!(linked.identity(), process.identity());
        assert_eq!(
            linked.backend.advertises().collect::<Vec<_>>(),
            process.backend.advertises().collect::<Vec<_>>()
        );
        assert_eq!(
            linked.backend.advertises().collect::<Vec<_>>(),
            vec![(Capability::ValueValidity, Mode::Bounded)]
        );
        assert_eq!(linked.origin(), ProviderOrigin::Linked);
        assert_eq!(process.origin(), ProviderOrigin::Process);
        assert_eq!(
            linked.bounds,
            Some(BTreeMap::from([("max_states".to_owned(), 8)]))
        );
        assert_eq!(process.bounds, None);
    }

    /// Trace: FR-005-AC-5, TC-012.
    #[test]
    fn backend_profile_projection_preserves_every_routing_capability() {
        let descriptor = profiled_descriptor();
        let projected = project_descriptor(&descriptor, None)
            .expect("the complete FSL profile projects into CG");

        assert_eq!(
            projected.profile.dynamics,
            BTreeSet::from([cg::Dynamics::Discrete, cg::Dynamics::Hybrid])
        );
        assert_eq!(
            projected.profile.fairness_kinds,
            BTreeSet::from([cg::FairnessKind::Weak, cg::FairnessKind::Strong])
        );
        assert_eq!(
            projected.profile.state_graph_forms,
            BTreeSet::from([
                cg::StateGraphForm::Possible,
                cg::StateGraphForm::AlwaysPossible,
                cg::StateGraphForm::UniquePath,
            ])
        );
        assert_eq!(
            projected.profile.reductions,
            BTreeSet::from([
                cg::Reduction::Symmetry,
                cg::Reduction::PartialOrder,
                cg::Reduction::Constraint,
            ])
        );
        assert_eq!(
            projected.profile.evidence_kinds,
            BTreeSet::from([cg::EvidenceKind::Exact])
        );
    }

    /// Trace: FR-005-AC-17, TC-013.
    #[test]
    fn backend_kind_uses_fsl_origin_for_the_same_identity() {
        let linked_registry = registry(ProviderOrigin::Linked, "kani");
        let process_registry = registry(ProviderOrigin::Process, "kani");
        let project = |registry: &Registry| {
            project_descriptor(
                registry
                    .descriptors()
                    .next()
                    .expect("one registered descriptor"),
                None,
            )
            .expect("FSL descriptor projects into CG")
        };
        let linked_descriptor = project(&linked_registry);
        let process_descriptor = project(&process_registry);
        let id = BackendId::from_wire("kani").expect("identity is valid");

        let linked = super::convert_backends(
            &crate::upstream::FslCg,
            &linked_registry,
            &[linked_descriptor],
        )
        .expect("linked Kani maps to its built-in kind");
        let process = super::convert_backends(
            &crate::upstream::FslCg,
            &process_registry,
            &[process_descriptor],
        )
        .expect("process origin maps to CG's process kind");

        assert_eq!(linked.get(&id), Some(&cg::BackendKind::Kani));
        assert_eq!(
            process.get(&id),
            Some(&cg::BackendKind::Process(cg::BackendId("kani".to_owned())))
        );
    }
}
