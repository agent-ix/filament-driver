// SPDX-License-Identifier: AGPL-3.0-or-later
//! Linked provider interface and the built-in Kani execution adapter.

use std::path::Path;
use std::sync::OnceLock;

use filament_contract_codegen::{
    execute_kani_obligation_decided, run_terminal_value, Candidate, DecidedRunRefusal,
    KaniExecutableHarness, KaniExecutionEvidence, KaniExecutionRefusal, KaniExecutionRequest,
    KaniInstallation, KaniObligationIdentity, KaniRunOutcome, KindOutput, RoutedItemOutput,
    StaleNotTractable, TerminalPairError, TractabilityLoadError, TractabilityTable,
    UnsupportedObligation,
};
use filament_exact::{Cancel, CancelCause};
use fsl_command::outcome_format::outcome_document_bytes;
use fsl_foundation::BackendId;
use fsl_foundation::RequestIndex;
use fsl_package_base::EmittedPackage;
use fsl_replay::{OutcomeDocument, OutcomeItem, OutcomeStage, ReplayRefusal};
use fsl_replay_base::outcome::label::Operation;
use fsl_replay_base::proof_result::{
    Certification, ProofBasis, TerminalValue, UnavailabilityCause,
};
use fsl_replay_base::result::terminal_data::IncompleteCause;
use fsl_replay_settle::TerminalRecord;
use ix_trace_rs::implements;

use crate::ProviderManifest;

/// The generated, routed items selected for one provider invocation.
///
/// A request is borrowed from CG's generation result: item indices, backend
/// identities, records and executable harnesses retain their upstream types.
#[derive(Clone, Copy, Debug)]
pub struct ProviderRequest<'a> {
    items: &'a [RoutedItemOutput],
}

impl<'a> ProviderRequest<'a> {
    /// The items routed to this provider, in request order.
    #[must_use]
    pub fn items(self) -> &'a [RoutedItemOutput] {
        self.items
    }

    /// A borrowed request over exactly `items`.
    #[must_use]
    pub const fn new(items: &'a [RoutedItemOutput]) -> Self {
        Self { items }
    }
}

/// Kani's bounded execution inputs. The caller owns the generated crate and
/// target directories; CG verifies each harness is present in that crate and
/// executes with the ceilings embedded in its identity.
#[derive(Clone, Copy, Debug)]
pub struct KaniExecutionLimits<'a> {
    /// Must match the ceilings embedded in the generated harness.
    pub ceilings: filament_contract_codegen::ProofCeilings,
    /// The explicitly selected Kani installation.
    pub installation: &'a KaniInstallation,
    /// Directory containing the generated harness source.
    pub crate_directory: &'a Path,
    /// Cargo target directory for Kani's build.
    pub target_directory: &'a Path,
    /// Launcher home directory when the caller knows it. The driver never reads it from the
    /// process environment or infers it from another path.
    pub home_directory: Option<&'a Path>,
}

/// Resource and execution configuration supplied to a provider.
#[derive(Clone, Copy, Debug)]
pub struct ProviderLimits<'a> {
    /// Kani execution configuration; absent when this provider has no Kani
    /// harnesses in the current binary.
    pub kani: Option<KaniExecutionLimits<'a>>,
}

/// A typed result for one routed provider item.
#[derive(Debug)]
pub struct ProviderItemResult<T = KaniExecutionEvidence, E = KaniProviderFailure> {
    /// The original request index.
    pub request_index: usize,
    /// The routed backend identity.
    pub backend: Candidate,
    /// Provider-specific typed data or the typed reason it did not complete.
    pub result: Result<T, E>,
    origin: Option<RoutedItemOutput>,
}

impl<T, E> ProviderItemResult<T, E> {
    /// Construct a provider result that has no retained generated obligation context.
    /// Such a value can be inspected, but cannot be prepared for E-9 replay.
    pub fn new(request_index: usize, backend: Candidate, result: Result<T, E>) -> Self {
        Self { request_index, backend, result, origin: None }
    }
}

impl ProviderItemResult<KaniExecutionEvidence, KaniProviderFailure> {
    /// Compose a terminal record for a Kani result through CG's authoritative map. A
    /// falsification needs FSL replay first.
    pub fn terminal_record(&self) -> Result<TerminalRecord, ProviderTerminalError> {
        let evidence = self
            .result
            .as_ref()
            .map_err(|_| ProviderTerminalError::ExecutionDidNotProduceEvidence)?;
        let value = run_terminal_value(evidence, None).map_err(|error| match error {
            TerminalPairError::MissingSettlement => {
                ProviderTerminalError::ReplayUnavailableForScalarObligation
            }
            other => ProviderTerminalError::TerminalPair(other),
        })?;
        let request_index = RequestIndex::new(self.request_index);
        let backend = self.backend.id().clone();
        Self::terminal_record_for_value(value, request_index, backend)
    }

    /// Prepare this falsified item for function E-9 replay. The generated obligation is retained
    /// from the provider invocation and must exactly match the supplied Codegen identity.
    #[implements("FR-009-AC-2", "FR-009-AC-31")]
    pub fn prepare_function_replay(
        self,
        package: &filament_contract_codegen::replay::function::ReplayPackage,
        identity: &KaniObligationIdentity,
        playback: &filament_contract_codegen::Playback<'_>,
    ) -> Result<PreparedProviderReplay, ProviderReplayError> {
        let evidence = self
            .result
            .as_ref()
            .map_err(|_| ProviderReplayError::ProviderDidNotProduceEvidence)?;
        if !matches!(evidence.outcome, KaniRunOutcome::Falsified { .. }) {
            return Err(ProviderReplayError::NotFalsified);
        }
        validate_function_origin(&self, identity)?;
        let request = package
            .prepare_counterexample(identity, playback)
            .map_err(ProviderReplayError::Preparation)?;
        Ok(PreparedProviderReplay { item: self, route: ProviderReplayRoute::Function(request) })
    }

    #[implements("FSpec-FR-331-AC-77", "FR-009-AC-4")]
    fn terminal_record_for_value(
        value: TerminalValue,
        request_index: RequestIndex,
        backend: BackendId,
    ) -> Result<TerminalRecord, ProviderTerminalError> {
        let effective = value.native_value();
        if let Some(basis) = effective.proof_basis() {
            let accepted_certification = matches!(
                effective.certification(),
                Some(Certification::Certified | Certification::Uncertified)
            );
            if !matches!(basis, ProofBasis::Checks { .. }) || !accepted_certification {
                return Err(ProviderTerminalError::UnsupportedProofBasis);
            }
        }
        match value {
            TerminalValue::Proved {
                basis: ProofBasis::Checks { success_checks },
                certification: Certification::Certified,
            } => Ok(TerminalRecord::proved(
                request_index,
                backend,
                success_checks,
            )),
            TerminalValue::Proved {
                basis: ProofBasis::Checks { .. },
                certification: Certification::Uncertified,
            }
            | TerminalValue::Inconclusive(
                fsl_replay_base::proof_result::InconclusiveCause::KaniVacuousProof,
            ) => TerminalRecord::from_nonrefuting_value(request_index, backend, value)
                .map_err(|_| ProviderTerminalError::UnsupportedTerminalValue),
            TerminalValue::Incomplete(cause) => {
                let cause: IncompleteCause = cause;
                Ok(TerminalRecord::incomplete(request_index, backend, cause))
            }
            TerminalValue::IncompleteShared(cause) => Ok(TerminalRecord::incomplete_shared(
                request_index,
                backend,
                cause,
            )),
            TerminalValue::Failed => Ok(TerminalRecord::failed(request_index, backend)),
            TerminalValue::ToolFailed(failure) => {
                Ok(TerminalRecord::tool_failed(request_index, backend, failure))
            }
            TerminalValue::Refuted => {
                Err(ProviderTerminalError::ReplayUnavailableForScalarObligation)
            }
            TerminalValue::Measured(_)
            | TerminalValue::Unsupported(UnavailabilityCause::Disposition) => {
                Err(ProviderTerminalError::UnsupportedTerminalValue)
            }
            TerminalValue::Proved { .. } | TerminalValue::ProofView(_) => {
                Err(ProviderTerminalError::UnsupportedProofBasis)
            }
            TerminalValue::Shared(_)
            | TerminalValue::Tested
            | TerminalValue::Declined { .. }
            | TerminalValue::Unsupported(_)
            | TerminalValue::Inconclusive(_)
            | TerminalValue::SpillStorageFailed(_) => {
                Err(ProviderTerminalError::UnsupportedTerminalValue)
            }
        }
    }

}

fn validate_function_origin(
    item: &ProviderItemResult<KaniExecutionEvidence, KaniProviderFailure>,
    supplied_identity: &KaniObligationIdentity,
) -> Result<(), ProviderReplayError> {
    let evidence = item.result.as_ref().map_err(|_| ProviderReplayError::ProviderDidNotProduceEvidence)?;
    let origin = item.origin.as_ref().ok_or(ProviderReplayError::MissingGeneratedOrigin)?;
    let generated = match &origin.output {
        KindOutput::Kani { harness: Some(harness), .. } => harness,
        _ => return Err(ProviderReplayError::MissingGeneratedOrigin),
    };
    let generated_identity = &generated.identity;
    let expected = generated_identity.harness_path().to_string();
    let supplied_harness = supplied_identity.harness_path().to_string();
    if origin.request_index != item.request_index
        || origin.backend != item.backend
        || evidence.harness_path != expected
        || supplied_harness != expected
        || generated_identity.ceilings != supplied_identity.ceilings
        || generated_identity.module_symbol != supplied_identity.module_symbol
        || generated_identity.harness_symbol != supplied_identity.harness_symbol
        || generated_identity.solver != supplied_identity.solver
        || generated_identity.unwind != supplied_identity.unwind
        || generated_identity.options != supplied_identity.options
        || generated_identity.witness_options != supplied_identity.witness_options
    {
        return Err(ProviderReplayError::ItemIdentityMismatch {
            expected_harness: expected,
            supplied_harness: supplied_harness.to_owned(),
        });
    }
    Ok(())
}

/// A provider item and its already prepared, identity-checked E-9 request.
///
/// This owns both sides of the association. The only way to obtain a replayed item is to consume
/// this value through [`PreparedProviderReplay::execute`].
pub struct PreparedProviderReplay {
    item: ProviderItemResult<KaniExecutionEvidence, KaniProviderFailure>,
    route: ProviderReplayRoute,
}

enum ProviderReplayRoute {
    Function(filament_contract_codegen::replay::e9::FunctionReplayRequest),
}

impl PreparedProviderReplay {
    /// Execute the retained route and pair its typed result with the same provider evidence.
    pub fn execute(
        self,
        output_owner: &mut fsl_foundation::budget::OutputAdmission,
        cancel: &Cancel,
    ) -> Result<ReplayedProviderItem, ProviderReplayError> {
        let evidence = self.item.result.as_ref()
            .map_err(|_| ProviderReplayError::ProviderDidNotProduceEvidence)?;
        let outcome = match self.route {
            ProviderReplayRoute::Function(request) => {
                ProviderReplayOutcome::E9(crate::e9::replay_function_e9(request, output_owner, cancel))
            }
        };
        let terminal_value = match &outcome {
            ProviderReplayOutcome::E9(replay) => Some(
                run_terminal_value(
                    evidence,
                    Some(filament_contract_codegen::replay::e9::replay_settlement(replay)),
                ).map_err(ProviderTerminalError::TerminalPair),
            ),
        };
        Ok(ReplayedProviderItem {
            item: self.item,
            terminal_value,
            outcome,
        })
    }
}

/// One provider item paired with the E-9 result produced from its matching harness request.
///
/// The fields stay private so callers cannot cross-pair another provider item's replay outcome.
///
/// Callers cannot assemble a value from a provider item and an unrelated replay result:
///
/// ```compile_fail
/// let _ = filament_driver::ReplayedProviderItem { request_index: 3 };
/// ```
#[derive(Debug)]
pub struct ReplayedProviderItem {
    item: ProviderItemResult<KaniExecutionEvidence, KaniProviderFailure>,
    terminal_value: Option<Result<TerminalValue, ProviderTerminalError>>,
    outcome: ProviderReplayOutcome,
}

/// The typed outcome retained alongside the original provider item after its E-9 execution.
#[derive(Debug)]
pub enum ProviderReplayOutcome {
    /// FSL's route result or original typed refusal.
    E9(Result<filament_contract_codegen::replay::e9::ReplayE9Result, ReplayRefusal>),
}

impl ReplayedProviderItem {
    /// The original provider request index.
    pub const fn request_index(&self) -> usize {
        self.item.request_index
    }

    /// The backend that produced the original evidence.
    pub fn backend(&self) -> &BackendId {
        self.item.backend.id()
    }

    /// The Kani evidence paired by C-09.
    pub fn evidence(&self) -> &KaniExecutionEvidence {
        self.item.result.as_ref().expect("replayed items retain provider evidence")
    }

    /// The terminal value Codegen mapped from this evidence and this item's FSL result/refusal.
    pub fn terminal_value(&self) -> Option<Result<&TerminalValue, &ProviderTerminalError>> {
        self.terminal_value.as_ref().map(Result::as_ref)
    }

    /// The owned route result, or the original typed FSL refusal.
    pub fn outcome(&self) -> &ProviderReplayOutcome {
        &self.outcome
    }
}

/// Why a provider item could not prepare or pair its own replay.
#[derive(Debug, thiserror::Error)]
pub enum ProviderReplayError {
    /// Provider execution did not return evidence.
    #[error("provider execution did not produce evidence")]
    ProviderDidNotProduceEvidence,
    /// The item did not end as a counterexample.
    #[error("only a falsified provider item can execute a counterexample replay")]
    NotFalsified,
    /// The supplied replay harness or its wire identity belongs to another provider item.
    #[error("provider item identity mismatch: expected {expected_harness}, supplied {supplied_harness}")]
    ItemIdentityMismatch {
        /// The Kani harness retained in the original evidence.
        expected_harness: String,
        /// The harness or identity supplied for the prepared replay.
        supplied_harness: String,
    },
    /// Codegen refused to prepare the item-specific request.
    #[error(transparent)]
    Preparation(filament_contract_codegen::replay::function::SpineReplayError),
    /// The matched E-9 request failed C-09 pairing.
    #[error(transparent)]
    Pairing(ProviderTerminalError),
    /// State-clause witness derivation refused before an E-9 replay result existed.
    #[error(transparent)]
    StateDerivation(filament_contract_codegen::replay::state_clause::StateClauseReplayError),
    /// The function request returned another E-9 result family.
    #[error("function E-9 dispatch returned a different replay result family")]
    UnexpectedResultFamily,
    /// This item was assembled without the generated obligation retained by `KaniProvider`.
    #[error("provider item has no retained generated obligation origin")]
    MissingGeneratedOrigin,
}

/// Why a Kani item does not yet have a terminal record.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProviderTerminalError {
    /// Kani execution returned a typed refusal instead of evidence.
    #[error("provider execution did not produce evidence")]
    ExecutionDidNotProduceEvidence,
    /// A falsified Kani result has no terminal record until FSL replay settles it.
    #[error("a falsified Kani result requires FSL replay before terminal recording")]
    ReplayUnavailableForScalarObligation,
    /// FSL has no backend-bearing constructor for a non-Kani proof basis or
    /// non-certified proof in this scalar Kani execution path.
    #[error("Kani proof basis has no backend-bearing FSL constructor")]
    UnsupportedProofBasis,
    /// CG rejected the outcome/settlement pair.
    #[error(transparent)]
    TerminalPair(#[from] TerminalPairError),
    /// CG produced a value for which FSL has no matching provider constructor.
    #[error("CG produced a terminal value not supported by the provider record API")]
    UnsupportedTerminalValue,
}

/// Why a routed Kani item did not yield evidence.
#[derive(Debug)]
pub enum KaniProviderFailure {
    /// Cancellation was already requested before this item's execution began.
    Cancelled(Option<CancelCause>),
    /// The item was not a Kani output or did not contain an executable harness.
    NoExecutableHarness,
    /// Routing supplied an item for another provider identity.
    UnexpectedBackend {
        /// The identity this provider registered.
        expected: String,
        /// The identity the routed item names.
        actual: String,
    },
    /// Provider execution limits differ from the ceilings used to generate the harness.
    LimitsMismatch {
        /// Caller-supplied execution limits.
        supplied: filament_contract_codegen::ProofCeilings,
        /// Ceilings recorded by the generated harness.
        generated: filament_contract_codegen::ProofCeilings,
    },
    /// No Kani execution configuration was supplied.
    MissingExecutionLimits,
    /// CG's execution API refused to run or interpret the backend result.
    Execution(KaniExecutionRefusal),
    /// CG's tractability decider refused the harness before any Kani process started
    /// (CG FR-056-AC-15). The refusal is CG's own `UnsupportedObligation::V2ClauseNotTractable`,
    /// unchanged.
    NotTractable {
        /// The generated artifact path of the refused harness.
        harness_path: String,
        /// CG's typed refusal, naming the node, operation, width, route and measured row.
        refusal: Box<UnsupportedObligation>,
    },
    /// CG found matching stale `not_tractable` evidence after its decider chose Run.
    StaleTractabilityEvidence {
        /// The generated artifact path of the blocked harness.
        harness_path: String,
        /// CG's historical row and matched operation/width.
        evidence: StaleNotTractable,
        /// CG's current generator version.
        current_generator_version: String,
        /// CG's current kernel version.
        current_kernel_version: u32,
    },
    /// CG's embedded tractability table failed to load, so no harness was launched.
    TractabilityUnavailable(TractabilityLoadError),
}

/// Backward-compatible name for Kani provider failures.
///
/// The shared result carrier now accepts provider-specific failure types, but
/// existing callers may continue to refer to the original Kani failure type.
pub type ProviderItemFailure = KaniProviderFailure;

/// Results returned by one provider invocation, in the request's item order.
#[derive(Debug)]
pub struct ProviderResults<T = KaniExecutionEvidence, E = KaniProviderFailure> {
    /// One typed result for every item in the provider request.
    pub items: Vec<ProviderItemResult<T, E>>,
}

impl<T, E> Default for ProviderResults<T, E> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

/// Kani's typed evidence and execution refusal carrier.
pub type KaniProviderResults = ProviderResults<KaniExecutionEvidence, KaniProviderFailure>;

impl ProviderResults<KaniExecutionEvidence, KaniProviderFailure> {
    /// Serialize these provider items with FSL's canonical `filament-outcome/1`
    /// document. This covers only the items in `self`; it is not a complete
    /// per-request outcome. Items that require replay or lack execution
    /// evidence remain typed errors; the driver does not invent settlements.
    pub fn outcome_bytes(&self) -> Result<Vec<u8>, ProviderOutcomeError> {
        let items = self
            .items
            .iter()
            .map(|item| {
                let mut terminal = item.terminal_record()?;
                Ok(OutcomeItem::from_terminal(&mut terminal))
            })
            .collect::<Result<Vec<_>, ProviderOutcomeError>>()?;
        outcome_document_bytes(&OutcomeDocument::settled(
            Operation::Prove,
            Some(OutcomeStage::S6b),
            items,
        ))
        .map_err(Into::into)
    }
}

/// Why provider results cannot yet be written as a complete outcome.
#[derive(Debug, thiserror::Error)]
pub enum ProviderOutcomeError {
    /// A provider item has no terminal until its replay lifecycle settles.
    #[error(transparent)]
    Terminal(#[from] ProviderTerminalError),
    /// FSL's canonical outcome serializer failed.
    #[error(transparent)]
    Encode(#[from] fsl_foundation::canonical_json::CanonicalJsonError),
}

/// A provider linked into the driver binary.
pub trait Provider {
    /// The FR-331 manifest this provider advertises.
    fn manifest(&self) -> ProviderManifest;

    /// Run the routed items with the exact emitted package, limits and
    /// caller-owned cancellation handle supplied by the driver.
    fn run(
        &self,
        package: &EmittedPackage,
        request: &ProviderRequest<'_>,
        limits: &ProviderLimits<'_>,
        cancel: &Cancel,
    ) -> KaniProviderResults;
}

/// The linked Kani provider, using CG's executor without reclassifying its
/// evidence or execution refusals.
#[derive(Clone, Debug)]
pub struct KaniProvider {
    manifest: ProviderManifest,
}

impl KaniProvider {
    /// Build the provider from the manifest it registers with the FSL registry.
    #[must_use]
    pub const fn new(manifest: ProviderManifest) -> Self {
        Self { manifest }
    }

    #[implements("FR-005-AC-22")]
    fn run_items(
        &self,
        request: &ProviderRequest<'_>,
        limits: &ProviderLimits<'_>,
        cancel: &Cancel,
    ) -> KaniProviderResults {
        self.run_items_with_executor(request, limits, cancel, |execution| {
            let table = shipped_table()?;
            execute_kani_obligation_decided(execution, table).map_err(provider_failure)
        })
    }

    /// Run provider items through the same execution-result path while allowing tests to supply
    /// deterministic CG evidence without launching Kani.
    fn run_items_with_executor(
        &self,
        request: &ProviderRequest<'_>,
        limits: &ProviderLimits<'_>,
        cancel: &Cancel,
        mut execute: impl FnMut(
            &KaniExecutionRequest<'_>,
        ) -> Result<KaniExecutionEvidence, KaniProviderFailure>,
    ) -> KaniProviderResults {
        let mut items = Vec::with_capacity(request.items.len());
        for item in request.items {
            let result = run_kani_item_with_executor(
                item,
                &self.manifest.identity,
                limits.kani,
                cancel,
                &mut execute,
            );
            items.push(ProviderItemResult {
                request_index: item.request_index,
                backend: item.backend.clone(),
                result,
                origin: Some(item.clone()),
            });
        }
        ProviderResults { items }
    }
}

impl Provider for KaniProvider {
    fn manifest(&self) -> ProviderManifest {
        self.manifest.clone()
    }

    fn run(
        &self,
        _package: &EmittedPackage,
        request: &ProviderRequest<'_>,
        limits: &ProviderLimits<'_>,
        cancel: &Cancel,
    ) -> KaniProviderResults {
        self.run_items(request, limits, cancel)
    }
}

fn run_kani_item_with_executor(
    item: &RoutedItemOutput,
    expected_identity: &str,
    limits: Option<KaniExecutionLimits<'_>>,
    cancel: &Cancel,
    execute: &mut impl FnMut(
        &KaniExecutionRequest<'_>,
    ) -> Result<KaniExecutionEvidence, KaniProviderFailure>,
) -> Result<KaniExecutionEvidence, KaniProviderFailure> {
    let has_harness = matches!(
        &item.output,
        KindOutput::Kani {
            harness: Some(_),
            ..
        }
    );
    let limits = validate_kani_item(
        expected_identity,
        item.backend.id().as_str(),
        has_harness,
        limits,
        cancel,
    )?;
    let KindOutput::Kani {
        harness: Some(harness),
        ..
    } = &item.output
    else {
        return Err(KaniProviderFailure::NoExecutableHarness);
    };
    ensure_matching_ceilings(limits.ceilings, harness.identity.ceilings)?;
    execute(&kani_execution_request(
        limits,
        cancel,
        KaniExecutableHarness::from(&**harness),
    ))
}

/// The shipped general-route scalar table, parsed once (CG's embedded file).
fn shipped_table() -> Result<&'static TractabilityTable, KaniProviderFailure> {
    static TABLE: OnceLock<Result<TractabilityTable, TractabilityLoadError>> = OnceLock::new();
    TABLE
        .get_or_init(TractabilityTable::shipped_general_route_scalar)
        .as_ref()
        .map_err(|error| KaniProviderFailure::TractabilityUnavailable(error.clone()))
}

#[implements("FR-005-AC-22")]
fn provider_failure(refusal: DecidedRunRefusal) -> KaniProviderFailure {
    match refusal {
        DecidedRunRefusal::Execution(refusal) => KaniProviderFailure::Execution(refusal),
        DecidedRunRefusal::NotTractable {
            harness_path,
            refusal,
        } => KaniProviderFailure::NotTractable {
            harness_path,
            refusal,
        },
        DecidedRunRefusal::StaleEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        } => KaniProviderFailure::StaleTractabilityEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        },
    }
}

fn kani_execution_request<'a>(
    limits: KaniExecutionLimits<'a>,
    cancel: &'a Cancel,
    harness: KaniExecutableHarness<'a>,
) -> KaniExecutionRequest<'a> {
    KaniExecutionRequest {
        cancel,
        installation: limits.installation,
        harness,
        crate_directory: limits.crate_directory,
        target_directory: limits.target_directory,
        home_directory: limits.home_directory,
    }
}

fn ensure_matching_ceilings(
    supplied: filament_contract_codegen::ProofCeilings,
    generated: filament_contract_codegen::ProofCeilings,
) -> Result<(), KaniProviderFailure> {
    if supplied == generated {
        Ok(())
    } else {
        Err(KaniProviderFailure::LimitsMismatch {
            supplied,
            generated,
        })
    }
}

fn validate_kani_item<'a>(
    expected_identity: &str,
    actual_identity: &str,
    has_harness: bool,
    limits: Option<KaniExecutionLimits<'a>>,
    cancel: &Cancel,
) -> Result<KaniExecutionLimits<'a>, KaniProviderFailure> {
    if expected_identity != actual_identity {
        return Err(KaniProviderFailure::UnexpectedBackend {
            expected: expected_identity.to_owned(),
            actual: actual_identity.to_owned(),
        });
    }
    if cancel.poll() {
        return Err(KaniProviderFailure::Cancelled(cancel.cause()));
    }
    if !has_harness {
        return Err(KaniProviderFailure::NoExecutableHarness);
    }
    limits.ok_or(KaniProviderFailure::MissingExecutionLimits)
}

#[cfg(test)]
mod tests {
    use super::{validate_function_origin, ProviderReplayError};
    use std::num::NonZeroU64;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, LazyLock};
    use std::time::Duration;

    use filament_contract_codegen::{
        Candidate, KaniInconclusiveReason, KaniRunOutcome, KaniSolver, MemoryObservation,
        ProofCeilings, SymbolicArgumentBounds, SymbolicBounds,
    };
    use filament_contract_codegen::{
        KaniExecutableHarness, KaniFailureCause, KaniFailurePhase, KaniNoVerdictDiagnostics,
        KaniStreamExcerpt,
    };
    use filament_exact::{Cancel, CancelCause};
    use filament_exact::{Integer, Rational};
    use fsl_foundation::BackendId;
    use fsl_foundation::SourceIdentity;
    use fsl_replay::{OutcomeDocument, OutcomeItem, OutcomeStage};
    use fsl_replay_base::bounds::ReplayLimits;
    use fsl_replay_base::limits::spine_limits::SpineLimits;
    use fsl_replay_base::limits::spine_limits::StageLimits;
    use fsl_replay_base::model_check::bound::verdict::{BoundComparison, Decision, UndecidedCause};
    use fsl_replay_base::outcome::label::Operation;
    use fsl_replay_base::proof_result::{Certification, ProofBasis, TerminalValue};
    use fsl_replay_base::result::terminal_data::IncompleteCause;
    use fsl_replay_engine::statistical::{
        ClaimForm, Coverage, StatisticalBasis, StatisticalConfidence, StatisticalMethod,
        StatisticalProvenance, StatisticalVerdict, VerdictBound,
    };
    use fsl_replay_spine::spine::DependencyInput;
    use ix_trace_rs::trace;
    use serde_json::Value;

    use super::{
        execute_kani_obligation_decided, kani_execution_request, provider_failure,
        KaniExecutionLimits, KaniProvider, KaniProviderFailure, ProviderItemResult, ProviderLimits,
        ProviderManifest, ProviderOutcomeError, ProviderRequest, ProviderResults,
        ProviderTerminalError,
    };
    use crate::{CompileInput, GenerationInput, KaniInput};
    use filament_contract_codegen::routed_contract_lowering_profile;
    use filament_contract_codegen::KaniInstallation;
    use filament_contract_codegen::{
        AdmittedItemAccounting, KaniExecutionEvidence, KindOutput, ObligationDisposition,
        ObligationRecord, ObligationSubject, RoutedItemOutput,
    };
    use filament_contract_codegen::{TractabilityTable, UnsupportedObligation};
    use filament_contract_model::{
        CheckedNodeId, CheckedPackageEvidence, CheckedPackageReadLimits, CheckedPackageV2,
        CheckedPackageV2ReadResult,
    };

    static REAL_ADMISSION: LazyLock<(CheckedNodeId, AdmittedItemAccounting)> =
        LazyLock::new(|| {
            let source = "language \"ix:native\" edition \"1-draft\";\n\
            profile v = \"filament.value.complete/v1\";\n\
            function f using v(x: Int[0, 9]): Boolean pure { x + 1 < 10 }\n";
            let compiled = fsl_replay_engine::compile_entry::compile_package(
                fsl_replay_spine::spine::compile::CompileRequest::new(
                    fsl_replay_spine::spine::compile::CompileUnit {
                        source: SourceIdentity::new("driver-test", "provider.native"),
                        package_name: "provider".to_owned(),
                        path: "provider.native",
                        bytes: source.as_bytes(),
                    },
                    &fsl_model_intake::ModelPackageInput::new(),
                    &DependencyInput::default(),
                    StageLimits::default(),
                    ReplayLimits::default(),
                ),
            )
            .expect("FSL compiles provider fixture");
            let mut evidence = CheckedPackageEvidence::new();
            evidence.support_feature("filament.value.complete/v1");
            let checked = match CheckedPackageV2::read(
                compiled.package().bytes(),
                CheckedPackageReadLimits::bounded(),
                &evidence,
            ) {
                CheckedPackageV2ReadResult::Admitted(package) => *package,
                other => panic!("IR admits FSL provider fixture: {other:?}"),
            };
            let node_id = checked
                .resolved_graph()
                .nodes
                .iter()
                .find(|node| node.declaration.is_none())
                .expect("checked expression node")
                .node_id
                .clone();
            let lowered = checked.lower(
                std::slice::from_ref(&node_id),
                &routed_contract_lowering_profile(),
            );
            let package = lowered.package.wire().unwrap_or_else(|| {
                panic!(
                    "native provider fixture lowering did not admit a contract package: {:?}",
                    lowered.records
                )
            });
            let record = package
                .wire()
                .feature_accounting
                .first()
                .expect("one exact request position")
                .clone();
            let occurrences = package
                .wire()
                .source_map
                .requested_items
                .first()
                .expect("one source-map request position")
                .occurrences
                .clone();
            (
                node_id,
                AdmittedItemAccounting {
                    record,
                    occurrences,
                },
            )
        });

    fn result(outcome: KaniRunOutcome) -> ProviderItemResult {
        result_at(4, outcome)
    }

    fn result_at(request_index: usize, outcome: KaniRunOutcome) -> ProviderItemResult {
        ProviderItemResult {
            request_index,
            backend: Candidate::new(BackendId::new("agent-ix/provider/kani")),
            result: Ok(KaniExecutionEvidence {
                ceilings: ceilings(),
                memory: MemoryObservation {
                    source: Some("fixture".to_owned()),
                    peak_resident_bytes: Some(16),
                },
                symbolic_arguments: vec![SymbolicArgumentBounds {
                    identifier: "value".to_owned(),
                    bounds: SymbolicBounds::Integer {
                        minimum: -1,
                        maximum: 1,
                    },
                }],
                kind: None,
                harness_path: "generated::claim".to_owned(),
                launcher_path: "/tools/cargo-kani".to_owned(),
                arguments: Vec::new(),
                unwind: 1,
                solver: KaniSolver::Cadical,
                tool_versions: filament_contract_codegen::KaniToolVersions::Unreported {
                    reason: filament_contract_codegen::KaniToolVersionsAbsence::NotProbed,
                },
                exit_code: Some(0),
                outcome,
                success_checks: 3,
                checks: Vec::new(),
                batch: None,
                diagnostics: None,
                failure_cause: None,
                shadow_size: None,
                proof_phase: None,
            }),
            origin: None,
        }
    }

    fn result_with_metadata(
        outcome: KaniRunOutcome,
        diagnostics: Option<KaniNoVerdictDiagnostics>,
        failure_cause: Option<KaniFailureCause>,
    ) -> ProviderItemResult {
        let mut item = result(outcome);
        let Ok(evidence) = &mut item.result else {
            unreachable!("result fixture always contains evidence")
        };
        evidence.diagnostics = diagnostics;
        evidence.failure_cause = failure_cause;
        item
    }

    /// Crossed generated harnesses fail before Codegen or FSL sees a prepared replay.
    #[test]
    fn function_replay_rejects_an_identity_from_another_generated_item() {
        let origin = generated_routed_item();
        let (scalar_identity, mut identity) = match &origin.output {
            KindOutput::Kani { harness: Some(harness), .. } => {
                let scalar = harness.identity.clone();
                let identity = KaniObligationIdentity {
                    ceilings: scalar.ceilings,
                    kind: filament_contract_codegen::ObligationKind::Postcondition,
                    clause: filament_contract_model::ClauseRef::new(
                        filament_contract_model::RequirementRef::parse("driver-test", "FR-009", 1)
                            .unwrap(),
                        filament_contract_model::ClauseId::new("fixture").unwrap(),
                    ),
                    source_span: serde_json::from_value(serde_json::json!({
                        "start": {"source": {"document": "driver-test", "revision": 1}, "line": 1, "column": 1, "byte_offset": 0},
                        "end": {"source": {"document": "driver-test", "revision": 1}, "line": 1, "column": 2, "byte_offset": 1}
                    })).unwrap(),
                    oracles: Vec::new(),
                    module_symbol: scalar.module_symbol.clone(),
                    harness_symbol: scalar.harness_symbol.clone(),
                    contract_symbol: None,
                    subject_path: None,
                    arguments: Vec::new(),
                    results: Vec::new(),
                    solver: scalar.solver,
                    unwind: scalar.unwind,
                    options: scalar.options.clone(),
                    witness_options: scalar.witness_options.clone(),
                };
                (scalar, identity)
            }
            _ => panic!("the fixture retains its generated scalar harness"),
        };
        let expected = identity.harness_path().to_string();
        let mut item = result_at(
            origin.request_index,
            KaniRunOutcome::Falsified { counterexample: "witness".to_owned() },
        );
        item.backend = origin.backend.clone();
        item.origin = Some(origin);
        let Ok(evidence) = &mut item.result else { unreachable!() };
        evidence.harness_path = expected.clone();

        assert!(validate_function_origin(&item, &identity).is_ok());
        let mut crossed = identity.clone();
        crossed.unwind += 1;
        assert_eq!(crossed.harness_path().to_string(), expected);
        assert!(matches!(
            validate_function_origin(&item, &crossed),
            Err(ProviderReplayError::ItemIdentityMismatch { .. })
        ));
        assert_eq!(scalar_identity.harness_path().to_string(), expected);
    }

    fn diagnostics(stderr: &str) -> KaniNoVerdictDiagnostics {
        KaniNoVerdictDiagnostics {
            phase: KaniFailurePhase::Launcher,
            stdout: KaniStreamExcerpt {
                text: "Kani Rust Verifier".to_owned(),
                omitted_bytes: 0,
            },
            stderr: KaniStreamExcerpt {
                text: stderr.to_owned(),
                omitted_bytes: 0,
            },
        }
    }

    fn ceilings() -> ProofCeilings {
        ProofCeilings {
            memory_bytes: NonZeroU64::new(1024).expect("positive memory ceiling"),
            wall_clock: Duration::from_secs(30),
        }
    }

    fn no_limits() -> ProviderLimits<'static> {
        ProviderLimits { kani: None }
    }

    #[derive(Debug, Eq, PartialEq)]
    struct NonKaniResult {
        outcome: &'static str,
        detail: u32,
    }

    #[derive(Debug, Eq, PartialEq)]
    struct NonKaniFailure {
        code: &'static str,
    }

    /// Trace: FR-005-AC-6, FR-005-AC-9.
    #[test]
    fn shared_provider_carrier_preserves_non_kani_data_and_failures() {
        let empty: ProviderResults<NonKaniResult, NonKaniFailure> = ProviderResults::default();
        assert!(empty.items.is_empty());

        let results: ProviderResults<NonKaniResult, NonKaniFailure> = ProviderResults {
            items: vec![
                ProviderItemResult {
                    request_index: 12,
                    backend: Candidate::new(BackendId::new("agent-ix/provider/model-checker")),
                    result: Ok(NonKaniResult {
                        outcome: "measured",
                        detail: 17,
                    }),
                    origin: None,
                },
                ProviderItemResult {
                    request_index: 19,
                    backend: Candidate::new(BackendId::new("agent-ix/provider/model-checker")),
                    result: Err(NonKaniFailure {
                        code: "resource-unavailable",
                    }),
                    origin: None,
                },
            ],
        };

        assert_eq!(results.items[0].request_index, 12);
        assert_eq!(
            results.items[0].backend.id().as_str(),
            "agent-ix/provider/model-checker"
        );
        assert_eq!(
            results.items[0].result,
            Ok(NonKaniResult {
                outcome: "measured",
                detail: 17,
            })
        );
        assert_eq!(results.items[1].request_index, 19);
        assert_eq!(
            results.items[1].backend.id().as_str(),
            "agent-ix/provider/model-checker"
        );
        assert_eq!(
            results.items[1].result,
            Err(NonKaniFailure {
                code: "resource-unavailable",
            })
        );
    }

    fn routed_item(identity: &str) -> RoutedItemOutput {
        let (checked_node, admitted) = &*REAL_ADMISSION;
        let checked_node = checked_node.clone();
        let harness_symbol: filament_contract_codegen::HarnessSymbol = "generated_harness"
            .to_owned()
            .try_into()
            .expect("valid harness symbol");
        RoutedItemOutput {
            request_index: 0,
            backend: Candidate::new(BackendId::new(identity)),
            admitted: admitted.clone(),
            output: KindOutput::Kani {
                record: Box::new(ObligationRecord {
                    request_index: 0,
                    kind: None,
                    subject: ObligationSubject::CheckedNode {
                        node_id: checked_node.clone(),
                        source_map: Vec::new(),
                    },
                    disposition: ObligationDisposition::Supported {
                        harness_symbol: harness_symbol.clone(),
                    },
                }),
                harness: None,
            },
        }
    }

    fn generated_routed_item() -> RoutedItemOutput {
        generated_routed_item_with(&crate::FslCg)
    }

    fn generated_routed_item_with(upstream: &impl crate::Upstream) -> RoutedItemOutput {
        let source = format!(
            "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"{}\";\n\
             function f using v(x: Int[0, 9]): Int[0, 10] pure {{ x + 1 }}\n",
            "filament.value.complete/v1"
        );
        let packages = fsl_model_intake::ModelPackageInput::new();
        let registry = crate::build_registry(&[ProviderManifest {
            identity: "kani".to_owned(),
            advertises: vec![(Some("value-validity".into()), Some("bounded".into()))],
            domains: Some(vec!["integer".to_owned()]),
            bounds: None,
            fairness_kinds: None,
            wire: None,
        }])
        .expect("the real Kani provider manifest is admitted");
        crate::drive(
            upstream,
            CompileInput {
                source: SourceIdentity::new("driver-test", "provider.native"),
                package_name: "provider",
                path: "provider.native",
                bytes: source.as_bytes(),
                packages: &packages,
                limits: SpineLimits::default(),
                cancel: Cancel::new(),
            },
            &registry,
            None,
            GenerationInput {
                kani: Some(KaniInput {
                    ceilings: ceilings(),
                    subject_path: "crate::subject",
                    unwind: 1,
                }),
                scalar_execution: None,
            },
        )
        .expect("the real driver and CG generation produce a Kani harness")
        .generation()
        .items
        .first()
        .cloned()
        .expect("one generated Kani item")
    }

    fn provider() -> KaniProvider {
        KaniProvider::new(ProviderManifest {
            identity: "kani".to_owned(),
            advertises: Vec::new(),
            domains: None,
            bounds: None,
            fairness_kinds: None,
            wire: None,
        })
    }

    /// Compile-time field witness: CG execution evidence remains available through the provider
    /// result without being projected into a driver-specific evidence type.
    #[test]
    fn provider_result_retains_kani_resource_and_argument_evidence() {
        let item = result(KaniRunOutcome::Verified);
        let evidence = item.result.expect("fixture carries Kani evidence");
        assert_eq!(evidence.ceilings, ceilings());
        assert_eq!(evidence.memory.peak_resident_bytes, Some(16));
        assert_eq!(evidence.symbolic_arguments[0].identifier, "value");
        assert_eq!(
            evidence.symbolic_arguments[0].bounds,
            SymbolicBounds::Integer {
                minimum: -1,
                maximum: 1
            }
        );
    }

    /// Trace: FR-005-AC-20.
    #[test]
    fn kani_request_forwards_only_the_explicit_home_directory() {
        const CHILD_MODE: &str = "FILAMENT_DRIVER_IR843_HOME_REQUEST_CHILD";
        if std::env::var_os(CHILD_MODE).is_some() {
            assert_request_home_directory();
            return;
        }

        let output = Command::new(std::env::current_exe().expect("test executable path"))
            .args([
                "--exact",
                "provider::tests::kani_request_forwards_only_the_explicit_home_directory",
            ])
            .env("HOME", "ir843-decoy-home")
            .env(CHILD_MODE, "1")
            .output()
            .expect("test child starts");
        assert!(
            output.status.success(),
            "request-home test child failed: status={:?}, stdout={}, stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn assert_request_home_directory() {
        let item = generated_routed_item();
        let KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &item.output
        else {
            panic!("generated fixture carries a Kani harness");
        };
        let cg_harness = KaniExecutableHarness::from(&**harness);
        let installation = KaniInstallation::new("unused-launcher");
        let cancel = Cancel::new();
        let crate_directory = Path::new("generated-crate");
        let target_directory = Path::new("generated-target");
        let explicit_home = std::env::current_dir()
            .expect("test current directory")
            .join("caller-home");
        let limits = KaniExecutionLimits {
            ceilings: ceilings(),
            installation: &installation,
            crate_directory,
            target_directory,
            home_directory: Some(&explicit_home),
        };

        let request = kani_execution_request(limits, &cancel, cg_harness);
        assert_eq!(request.home_directory, Some(explicit_home.as_path()));

        let limits_without_home = KaniExecutionLimits {
            home_directory: None,
            ..limits
        };
        let request_without_home = kani_execution_request(
            limits_without_home,
            &cancel,
            KaniExecutableHarness::from(&**harness),
        );
        assert_eq!(request_without_home.home_directory, None);
    }

    fn nonexistent_launch_limits<'a>(installation: &'a KaniInstallation) -> ProviderLimits<'a> {
        ProviderLimits {
            kani: Some(KaniExecutionLimits {
                ceilings: ceilings(),
                installation,
                crate_directory: Path::new("/nonexistent/crate"),
                target_directory: Path::new("/nonexistent/target"),
                home_directory: None,
            }),
        }
    }

    /// A general-route scalar harness submitted through the provider's production path
    /// (`run_items`, which `Provider::run` calls) is refused with CG's typed measured row before
    /// any Kani launch. The launcher and crate do not exist, so a launch attempt would be a
    /// different refusal (`Execution`).
    #[trace("TC-012", "FR-005-AC-22")]
    #[test]
    fn general_route_scalar_harness_with_stale_evidence_is_refused_before_any_kani_launch() {
        let item = generated_routed_item();
        let KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &item.output
        else {
            panic!("generated fixture carries a Kani harness");
        };
        assert_eq!(
            harness.identity.integer_representation,
            filament_contract_codegen::ScalarIntegerRepresentation::General,
            "the driver generates the general route"
        );
        let request = ProviderRequest::new(std::slice::from_ref(&item));
        let installation = KaniInstallation::new("/nonexistent/cargo-kani");
        let limits = nonexistent_launch_limits(&installation);

        let results = provider().run_items(&request, &limits, &Cancel::new());

        let Err(KaniProviderFailure::StaleTractabilityEvidence {
            harness_path,
            evidence,
            current_generator_version,
            current_kernel_version,
        }) = &results.items[0].result
        else {
            panic!(
                "expected stale evidence refusal, got {:?}",
                results.items[0].result
            );
        };
        assert_eq!(harness_path, &harness.rust.path);
        assert_eq!(
            evidence.reason.operation_id,
            harness.identity.operation_identity
        );
        assert_eq!(evidence.reason.width_bits, 4, "Int[0, 9] is 4 bits");
        assert_eq!(
            evidence.evidence_row.route,
            filament_contract_codegen::IntegerRoute::General
        );
        let table =
            TractabilityTable::shipped_general_route_scalar().expect("the shipped row loads");
        assert_eq!(*evidence.evidence_row, table.rows()[0]);
        assert_eq!(
            current_generator_version,
            filament_contract_codegen::GENERATOR_VERSION
        );
        assert_eq!(
            *current_kernel_version,
            filament_contract_codegen::KERNEL_VERSION
        );
        assert!(
            results.items[0].terminal_record().is_err(),
            "a refusal yields no terminal record"
        );
    }

    /// A current matching `not_tractable` row still refuses through CG's decided-run boundary.
    /// This control distinguishes the current-row rule from the stale-evidence refusal above.
    #[trace("TC-012", "FR-005-AC-22")]
    #[test]
    fn general_route_scalar_harness_with_current_evidence_is_refused_before_any_kani_launch() {
        let item = generated_routed_item();
        let KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &item.output
        else {
            panic!("generated fixture carries a Kani harness");
        };
        let mut row = TractabilityTable::shipped_general_route_scalar()
            .expect("the shipped row loads")
            .rows()[0]
            .clone();
        row.generator_version = filament_contract_codegen::GENERATOR_VERSION.to_owned();
        row.kernel_version = filament_contract_codegen::KERNEL_VERSION;
        let table = TractabilityTable::from_rows(vec![row.clone()]);
        let request = ProviderRequest::new(std::slice::from_ref(&item));
        let installation = KaniInstallation::new("/nonexistent/cargo-kani");
        let limits = nonexistent_launch_limits(&installation);
        let mut executor_called = false;

        let results =
            provider().run_items_with_executor(&request, &limits, &Cancel::new(), |execution| {
                executor_called = true;
                execute_kani_obligation_decided(execution, &table).map_err(provider_failure)
            });

        assert!(executor_called, "the CG decision boundary is exercised");
        let Err(KaniProviderFailure::NotTractable {
            harness_path,
            refusal,
        }) = &results.items[0].result
        else {
            panic!(
                "expected current not-tractable refusal, got {:?}",
                results.items[0].result
            );
        };
        assert_eq!(harness_path, &harness.rust.path);
        assert!(matches!(
            refusal.as_ref(),
            UnsupportedObligation::V2ClauseNotTractable {
                operation_identity,
                width_bits: 4,
                route: filament_contract_codegen::IntegerRoute::General,
                row: evidence_row,
                ..
            } if operation_identity == &harness.identity.operation_identity && evidence_row.as_ref() == &row
        ));
        assert!(results.items[0].terminal_record().is_err());
    }

    /// A harness CG generated on the native-integer route (`generate_routed_native`) is not
    /// refused by the general-route row: it proceeds to CG's own execution, whose first refusal
    /// for a crate directory that does not contain the generated source is `HarnessNotInCrate`.
    #[trace("TC-012", "FR-005-AC-22")]
    #[test]
    fn native_route_scalar_harness_still_reaches_execution() {
        let item = generated_routed_item_with(&crate::upstream::NativeRouteFslCg);
        let KindOutput::Kani {
            harness: Some(harness),
            ..
        } = &item.output
        else {
            panic!("generated fixture carries a Kani harness");
        };
        assert_eq!(
            harness.identity.integer_representation,
            filament_contract_codegen::ScalarIntegerRepresentation::Native,
            "the fixture is a genuine native-route harness"
        );
        let request = ProviderRequest::new(std::slice::from_ref(&item));
        let installation = KaniInstallation::new("/nonexistent/cargo-kani");
        let limits = nonexistent_launch_limits(&installation);

        let results = provider().run_items(&request, &limits, &Cancel::new());

        assert!(
            matches!(
                results.items[0].result,
                Err(KaniProviderFailure::Execution(
                    filament_contract_codegen::KaniExecutionRefusal::HarnessNotInCrate { .. }
                ))
            ),
            "{:?}",
            results.items[0].result
        );
    }

    /// Trace: FR-005-AC-21.
    #[test]
    fn provider_result_preserves_optional_cg_diagnostics_and_failure_cause() {
        let routed_item = generated_routed_item();
        let request = ProviderRequest::new(std::slice::from_ref(&routed_item));
        let installation = KaniInstallation::new("unused-test-launcher");
        let limits = ProviderLimits {
            kani: Some(KaniExecutionLimits {
                ceilings: ceilings(),
                installation: &installation,
                crate_directory: Path::new("unused-test-crate"),
                target_directory: Path::new("unused-test-target"),
                home_directory: None,
            }),
        };

        let diagnostic = diagnostics("launcher gave no verdict");
        let failure_cause = KaniFailureCause::OutOfMemory;
        let cases = [
            (
                result_with_metadata(
                    KaniRunOutcome::Inconclusive {
                        reason: KaniInconclusiveReason::NoVerdict,
                    },
                    Some(diagnostic.clone()),
                    Some(failure_cause.clone()),
                )
                .result
                .expect("fixture carries CG evidence"),
                Some(diagnostic),
                Some(failure_cause),
            ),
            (
                result_with_metadata(KaniRunOutcome::Verified, None, None)
                    .result
                    .expect("fixture carries CG evidence"),
                None,
                None,
            ),
        ];

        for (cg_evidence, expected_diagnostics, expected_failure_cause) in cases {
            let mut executor_called = false;
            let mut evidence_to_return = Some(cg_evidence);
            let results = provider().run_items_with_executor(
                &request,
                &limits,
                &Cancel::new(),
                |execution_request| {
                    executor_called = true;
                    assert_eq!(execution_request.home_directory, None);
                    Ok(evidence_to_return
                        .take()
                        .expect("single-item provider request executes once"))
                },
            );

            assert!(executor_called, "provider reaches the execution seam");
            let retained = results.items[0]
                .result
                .as_ref()
                .expect("provider retains successful CG evidence");
            assert_eq!(retained.diagnostics, expected_diagnostics);
            assert_eq!(retained.failure_cause, expected_failure_cause);
        }
    }

    /// Trace: FR-009-AC-14, FR-009-AC-15.
    #[test]
    fn cg_terminal_mapping_reads_original_failure_cause_not_diagnostics() {
        let failure_cause = KaniFailureCause::OutOfMemory;
        let with_diagnostics = result_with_metadata(
            KaniRunOutcome::Inconclusive {
                reason: KaniInconclusiveReason::FailedWithoutCounterexample,
            },
            Some(diagnostics("arbitrary diagnostic text")),
            Some(failure_cause.clone()),
        );
        let without_diagnostics = result_with_metadata(
            KaniRunOutcome::Inconclusive {
                reason: KaniInconclusiveReason::FailedWithoutCounterexample,
            },
            None,
            Some(failure_cause),
        );

        let mapped = with_diagnostics
            .terminal_record()
            .expect("CG maps its retained failure cause");
        assert_eq!(
            with_diagnostics
                .result
                .as_ref()
                .expect("fixture carries evidence")
                .failure_cause,
            Some(KaniFailureCause::OutOfMemory)
        );
        let mapped_without_diagnostics = without_diagnostics
            .terminal_record()
            .expect("diagnostics are not an input to CG's terminal map");
        assert!(matches!(
            mapped.value(),
            TerminalValue::Incomplete(IncompleteCause::ResourceExhausted)
        ));
        assert!(matches!(
            mapped_without_diagnostics.value(),
            TerminalValue::Incomplete(IncompleteCause::ResourceExhausted)
        ));

        let absent_cause = result_with_metadata(
            KaniRunOutcome::Inconclusive {
                reason: KaniInconclusiveReason::FailedWithoutCounterexample,
            },
            Some(diagnostics("the text does not imply a cause")),
            None,
        );
        assert!(matches!(
            absent_cause
                .terminal_record()
                .expect("CG maps the evidence with its absent cause")
                .value(),
            TerminalValue::Failed
        ));
    }

    /// Trace: FR-009-AC-4, FSpec-FR-331-AC-77.
    #[trace("FSpec-FR-331-AC-77")]
    #[test]
    fn proved_kani_result_uses_cgs_terminal_mapping() {
        let terminal = result(KaniRunOutcome::Verified)
            .terminal_record()
            .expect("verified evidence maps without replay");
        assert_eq!(terminal.request_index().get(), 4);
        assert_eq!(
            terminal
                .backend()
                .expect("provider record carries backend")
                .as_str(),
            "agent-ix/provider/kani"
        );
        assert!(matches!(
            terminal.value(),
            TerminalValue::Proved {
                basis: ProofBasis::Checks { success_checks: 3 },
                certification: Certification::Certified,
            }
        ));

        let vacuous = result(KaniRunOutcome::CoverUnsatisfied {
            satisfied: 0,
            total: 1,
        })
        .terminal_record()
        .expect("CG maps an unsatisfied cover to a vacuous proof");
        assert!(matches!(
            vacuous.value(),
            TerminalValue::Proved {
                basis: ProofBasis::Checks { success_checks: 0 },
                certification: Certification::Certified,
            }
        ));

        let timed_out = result(KaniRunOutcome::Inconclusive {
            reason: KaniInconclusiveReason::TimedOut,
        })
        .terminal_record()
        .expect("CG maps a timeout to an incomplete terminal");
        assert!(matches!(
            timed_out.value(),
            TerminalValue::Incomplete(IncompleteCause::TimedOut)
        ));
    }

    /// Trace: FSpec-FR-331-AC-77; cancellation remains the same typed incomplete cause.
    #[trace("FSpec-FR-331-AC-77")]
    #[test]
    fn cancelled_incomplete_terminal_uses_fsl_constructor() {
        let request_index = fsl_foundation::RequestIndex::new(8);
        let backend = BackendId::new("kani".to_owned());
        let record = ProviderItemResult::<KaniExecutionEvidence, KaniProviderFailure>::terminal_record_for_value(
            TerminalValue::Incomplete(IncompleteCause::Cancelled {
                source: CancelCause::Deadline,
            }),
            request_index,
            backend.clone(),
        )
        .expect("a cancellation maps to an FSL incomplete record");

        assert!(matches!(
            record.value(),
            TerminalValue::Incomplete(IncompleteCause::Cancelled {
                source: CancelCause::Deadline,
            })
        ));
        assert_eq!(record.request_index(), request_index);
        assert_eq!(record.backend(), Some(&backend));
    }

    /// Trace: FSpec-FR-331-AC-77; keep the shared cause allocation intact.
    #[trace("FSpec-FR-331-AC-77")]
    #[test]
    fn shared_incomplete_terminal_preserves_cause_identity() {
        let request_index = fsl_foundation::RequestIndex::new(9);
        let backend = BackendId::new("kani".to_owned());
        let cause = Arc::new(IncompleteCause::TimedOut);
        let record = ProviderItemResult::<KaniExecutionEvidence, KaniProviderFailure>::terminal_record_for_value(
            TerminalValue::IncompleteShared(Arc::clone(&cause)),
            request_index,
            backend.clone(),
        )
        .expect("a shared incomplete cause has an FSL owner constructor");

        let TerminalValue::IncompleteShared(retained) = record.value() else {
            panic!("FSL keeps the shared incomplete representation");
        };
        assert!(Arc::ptr_eq(retained, &cause));
        assert_eq!(record.request_index(), request_index);
        assert_eq!(record.backend(), Some(&backend));
    }

    /// Trace: FSpec-FR-331-AC-77; failed evidence maps to FSL's failed constructor.
    #[trace("FSpec-FR-331-AC-77")]
    #[test]
    fn failed_kani_result_uses_fsl_failed_constructor() {
        let failed = result(KaniRunOutcome::Inconclusive {
            reason: KaniInconclusiveReason::NoVerdict,
        })
        .terminal_record()
        .expect("CG maps no-verdict evidence to failed");

        assert!(matches!(failed.value(), TerminalValue::Failed));
        assert_eq!(failed.request_index().get(), 4);
        assert_eq!(
            failed.backend().map(BackendId::as_str),
            Some("agent-ix/provider/kani")
        );
    }

    #[trace("TC-016", "FR-009-AC-25", "FSpec-FR-331-AC-77")]
    #[test]
    fn provider_tool_failure_retains_cause_and_item_identity() {
        for failure in [
            fsl_replay_base::proof_result::ToolFailure::Crash,
            fsl_replay_base::proof_result::ToolFailure::FrameLength {
                limit: 1024,
                value: 1025,
            },
            fsl_replay_base::proof_result::ToolFailure::TotalBytes {
                limit: 4096,
                value: 5000,
            },
        ] {
            let request_index = fsl_foundation::RequestIndex::new(7);
            let backend = fsl_foundation::BackendId::new("kani".to_owned());
            let record = ProviderItemResult::<KaniExecutionEvidence, KaniProviderFailure>::terminal_record_for_value(
                TerminalValue::ToolFailed(failure),
                request_index,
                backend.clone(),
            )
            .expect("tool failure has an owner-defined terminal constructor");

            assert!(matches!(
                record.value(),
                TerminalValue::ToolFailed(actual) if *actual == failure
            ));
            assert_eq!(record.request_index(), request_index);
            assert_eq!(record.backend(), Some(&backend));
        }
    }

    /// Trace: FR-009-AC-4, TC-016; serialize CG's terminal through FSL's outcome API.
    #[test]
    fn provider_results_use_fsl_outcome_serializer() {
        let results = ProviderResults {
            items: vec![result(KaniRunOutcome::Verified)],
        };
        let mut record = results.items[0]
            .terminal_record()
            .expect("verified result has a terminal");
        let expected =
            fsl_command::outcome_format::outcome_document_bytes(&OutcomeDocument::settled(
                Operation::Prove,
                Some(OutcomeStage::S6b),
                vec![OutcomeItem::from_terminal(&mut record)],
            ))
            .expect("FSL serializes the typed outcome");

        assert_eq!(
            results
                .outcome_bytes()
                .expect("provider results use FSL serialization"),
            expected
        );
    }

    /// Trace: FR-009-AC-5, TC-016; serialize each provider item once in order.
    #[test]
    fn provider_outcome_bytes_include_each_provider_item_once_in_request_order() {
        let results = ProviderResults {
            items: vec![
                result_at(2, KaniRunOutcome::Verified),
                result_at(5, KaniRunOutcome::Verified),
            ],
        };
        let document: Value = serde_json::from_slice(
            &results
                .outcome_bytes()
                .expect("both provider items have terminals"),
        )
        .expect("FSL bytes are JSON");
        let items = document["items"].as_array().expect("items is an array");

        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["request_index"], 2);
        assert_eq!(items[1]["request_index"], 5);
        assert_eq!(items[0]["result"], "proved");
        assert_eq!(items[1]["result"], "proved");
    }

    /// Trace: FR-009-AC-2, FR-009-AC-4, FR-009-AC-31, TC-016.
    #[trace("FR-009-AC-2", "FR-009-AC-4", "FR-009-AC-31", "TC-016")]
    #[test]
    fn falsified_scalar_does_not_guess_a_replay_settlement() {
        let error = result(KaniRunOutcome::Falsified {
            counterexample: "witness".to_owned(),
        })
        .terminal_record()
        .expect_err("a falsified result has no terminal without replay settlement");
        assert_eq!(
            error,
            ProviderTerminalError::ReplayUnavailableForScalarObligation
        );
        let results = ProviderResults {
            items: vec![result(KaniRunOutcome::Falsified {
                counterexample: "witness".to_owned(),
            })],
        };
        assert!(matches!(
            results.outcome_bytes(),
            Err(ProviderOutcomeError::Terminal(
                ProviderTerminalError::ReplayUnavailableForScalarObligation
            ))
        ));

    }

    /// Trace: FR-009-AC-4, FR-009-AC-31, TC-016.
    #[trace("FR-009-AC-4", "FR-009-AC-31", "TC-016")]
    #[test]
    fn uncertified_scalar_proofs_retain_their_basis_and_certification() {
        let backend = BackendId::new("agent-ix/provider/kani");
        let value = TerminalValue::Proved {
            basis: ProofBasis::Checks { success_checks: 3 },
            certification: Certification::Uncertified,
        };
        let terminal = ProviderItemResult::terminal_record_for_value(
            value,
            fsl_foundation::RequestIndex::new(4),
            backend.clone(),
        )
        .expect("uncertified Kani checks retain their exact terminal value");

        assert!(matches!(
            terminal.value(),
            TerminalValue::Proved {
                basis: ProofBasis::Checks { success_checks: 3 },
                certification: Certification::Uncertified,
            }
        ));
        assert_eq!(terminal.request_index().get(), 4);
        assert_eq!(terminal.backend(), Some(&backend));
    }

    /// Trace: FR-009-AC-4, FR-009-AC-31, TC-016.
    #[trace("FR-009-AC-4", "FR-009-AC-31", "TC-016")]
    #[test]
    fn kani_vacuous_proof_inconclusive_value_is_retained() {
        let backend = BackendId::new("agent-ix/provider/kani");
        let value = TerminalValue::Inconclusive(
            fsl_replay_base::proof_result::InconclusiveCause::KaniVacuousProof,
        );
        let terminal = ProviderItemResult::terminal_record_for_value(
            value,
            fsl_foundation::RequestIndex::new(4),
            backend.clone(),
        )
        .expect("Kani vacuous proof keeps the typed inconclusive cause");

        assert!(matches!(
            terminal.value(),
            TerminalValue::Inconclusive(
                fsl_replay_base::proof_result::InconclusiveCause::KaniVacuousProof
            )
        ));
        assert_eq!(terminal.request_index().get(), 4);
        assert_eq!(terminal.backend(), Some(&backend));
    }

    /// Trace: FR-009-AC-4.
    #[test]
    fn execution_refusal_is_not_rewritten_as_a_terminal_outcome() {
        let item = ProviderItemResult {
            request_index: 0,
            backend: Candidate::new(BackendId::new("agent-ix/provider/kani")),
            result: Err(KaniProviderFailure::NoExecutableHarness),
            origin: None,
        };
        assert_eq!(
            item.terminal_record().expect_err("there is no evidence"),
            ProviderTerminalError::ExecutionDidNotProduceEvidence
        );
    }

    /// Trace: FR-006-AC-15; statistical measurements are not Kani proof terminals.
    #[test]
    fn measured_fsl_value_remains_unmapped_in_kani_terminal_projection() {
        let half = Rational::new(Integer::one(), Integer::from(2_i64))
            .expect("one-half is a valid rational");
        let confidence = StatisticalConfidence::new(half.clone(), half.clone(), half.clone())
            .expect("one-half is a valid confidence value");
        let verdict = StatisticalVerdict {
            decision: Decision::Undecided(UndecidedCause::IndifferenceRegion),
            bound: VerdictBound {
                form: ClaimForm::Probability,
                comparison: BoundComparison::GreaterOrEqual,
                threshold: half.clone(),
                level: None,
            },
            estimate: None,
            interval: None,
            quantile: None,
            basis: StatisticalBasis {
                method: StatisticalMethod::Okamoto,
                confidence,
                samples: 0,
                draws: 0,
                tests: 0,
                alpha_per_test: half.clone(),
                beta_per_test: half,
                coverage: Coverage::FiniteSample,
                delay_grid_bits: None,
            },
            provenance: StatisticalProvenance {
                seed: 0,
                timed_horizon: None,
                delay_grid_bits: None,
                max_sample_steps: None,
                sampler: filament_semantic_value::selection::DefinitionRef::new(
                    "agent-ix",
                    "filament.simulation.sampler/v1",
                )
                .expect("sampler has a valid identity"),
                tests: Vec::new(),
            },
            tests: Vec::new(),
            witnesses: Vec::new(),
            witnesses_found: 0,
        };

        assert!(matches!(
            ProviderItemResult::<KaniExecutionEvidence, KaniProviderFailure>::terminal_record_for_value(
                TerminalValue::Measured(Box::new(verdict)),
                fsl_foundation::RequestIndex::new(0),
                fsl_foundation::BackendId::new("agent-ix/provider/kani"),
            ),
            Err(ProviderTerminalError::UnsupportedTerminalValue)
        ), "a statistical measurement must not produce a Kani terminal");
    }

    /// Trace: FR-005-AC-2.
    #[test]
    fn kani_item_preflight_preserves_cancellation_and_backend_mismatch() {
        let provider = provider();
        let item = routed_item("kani");
        let request = ProviderRequest::new(std::slice::from_ref(&item));
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let cancelled = provider.run_items(&request, &no_limits(), &cancel);
        assert!(matches!(
            cancelled.items[0].result,
            Err(KaniProviderFailure::Cancelled(Some(CancelCause::Requested)))
        ));

        let mismatched = routed_item("agent-ix/provider/other");
        let request = ProviderRequest::new(std::slice::from_ref(&mismatched));
        let results = provider.run_items(&request, &no_limits(), &Cancel::new());
        assert!(matches!(
            results.items[0].result,
            Err(KaniProviderFailure::UnexpectedBackend { .. })
        ));
    }

    /// Trace: FR-005-AC-2.
    #[test]
    fn kani_item_preflight_reports_missing_limits_and_harness() {
        let provider = provider();
        let with_harness = generated_routed_item();
        let request = ProviderRequest::new(std::slice::from_ref(&with_harness));
        let missing_limits = provider.run_items(&request, &no_limits(), &Cancel::new());
        assert!(matches!(
            missing_limits.items[0].result,
            Err(KaniProviderFailure::MissingExecutionLimits)
        ));

        let without_harness = routed_item("kani");
        let request = ProviderRequest::new(std::slice::from_ref(&without_harness));
        let missing_harness = provider.run_items(&request, &no_limits(), &Cancel::new());
        assert!(matches!(
            missing_harness.items[0].result,
            Err(KaniProviderFailure::NoExecutableHarness)
        ));
    }

    /// Trace: FR-005-AC-2.
    #[test]
    fn kani_execution_refuses_limits_that_differ_from_generated_identity() {
        let generated = ceilings();
        let item = generated_routed_item();
        let request = ProviderRequest::new(std::slice::from_ref(&item));
        let installation = KaniInstallation::new(PathBuf::from("unused-cg-launcher"));
        let mismatches = [
            ProofCeilings {
                memory_bytes: NonZeroU64::new(2048).expect("positive memory ceiling"),
                ..generated
            },
            ProofCeilings {
                wall_clock: Duration::from_secs(31),
                ..generated
            },
        ];
        for supplied in mismatches {
            let limits = ProviderLimits {
                kani: Some(KaniExecutionLimits {
                    ceilings: supplied,
                    installation: &installation,
                    crate_directory: Path::new("."),
                    target_directory: Path::new("."),
                    home_directory: None,
                }),
            };
            let results = provider().run_items(&request, &limits, &Cancel::new());
            assert!(matches!(
                results.items[0].result,
                Err(KaniProviderFailure::LimitsMismatch {
                    supplied: actual_supplied,
                    generated: actual_generated,
                }) if actual_supplied == supplied && actual_generated == generated
            ));
        }
    }
}
