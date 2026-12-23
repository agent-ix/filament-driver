// SPDX-License-Identifier: AGPL-3.0-or-later
//! The upstream calls the driver makes, as one trait.
//!
//! [`FslCg`] is the production implementation. Its compile operation composes
//! FSL's typed front-end lifecycle; the other methods call one FSL or CG
//! operation each. The trait lets tests wrap `FslCg`, record driver calls and
//! still run the real functions.

use filament_contract_codegen::{
    generate_routed, negotiate_contract_package, BackendKind, BackendProviderEnvelope,
    ContractItemSettlement, ContractNegotiationError, ContractRequestPosition, GenerationContexts,
    NegotiationDescriptor, RoutedGeneration, RoutedGenerationError, RoutedGenerationItem,
};
use filament_contract_model::{
    read_checked_package_bounded, CheckedPackageDispatchResult, CheckedPackageEvidence,
    CheckedPackageReadLimits, CheckedPackageV2, ContractPackageV1,
};
use filament_exact::{Bounds, Cancel, StorageBudget};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_foundation::diagnostic::StageFailure;
use fsl_foundation::SourceIdentity;
use fsl_model_intake::ModelPackageInput;
use fsl_package_base::CheckedPackage;
use fsl_package_read::export::{BoundItem, ExportRefusal};
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_engine::spine::{check, package};
use fsl_replay_spine::spine::{
    parse, refusal_or_fault, select, AdmittedModels, CheckedUnit, DependencyInput, EmittedUnit,
    FrontEndFailure, FrontEndStop, ParseRequest, SpineStage,
};
use fsl_route::routing::{route, RouteDisposition};
use fsl_route::Candidate;
use fsl_semantics_check::check::RequirementMap;
use ix_trace_rs::implements;

use crate::{DriverFault, DriverRefusal};

#[derive(Clone, Copy, Debug)]
enum LifecycleOperation {
    Parse,
    Select,
    Check,
    Package,
}

impl LifecycleOperation {
    fn stage(self) -> SpineStage {
        match self {
            Self::Parse => SpineStage::Source,
            Self::Select => SpineStage::Intake,
            Self::Check => SpineStage::Check,
            Self::Package => SpineStage::Emit,
        }
    }
}

fn driver_refusal(failure: FrontEndFailure, operation: LifecycleOperation) -> DriverRefusal {
    match failure {
        StageFailure::Cancelled(cause) => DriverRefusal::Cancelled {
            stage: operation.stage(),
            cause,
        },
        failure => match refusal_or_fault(failure) {
            Ok(refusal) => DriverRefusal::Compile(refusal),
            Err(FrontEndStop::Cancelled(cause)) => DriverRefusal::Cancelled {
                stage: operation.stage(),
                cause,
            },
            Err(FrontEndStop::Kernel(stop)) => DriverRefusal::CompileStopped {
                stage: operation.stage(),
                stop,
            },
            Err(FrontEndStop::Fault(fault)) => DriverRefusal::Fault(DriverFault::Spine {
                stage: operation.stage(),
                fault,
            }),
        },
    }
}

/// The FSL and CG calls [`crate::drive`] makes.
pub trait Upstream {
    /// Whether the checked package declares an abstraction relation.
    fn has_abstraction_relation(&self, package: &CheckedPackage) -> bool;
    /// FSL FR-307's per-item binding export.
    fn export_bindings(
        &self,
        package: &CheckedPackage,
        items: &[OccurrenceKey],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<Result<BoundItem, ExportRefusal>>, filament_exact::Stop>;
    /// S1 to S4 and the E4 emitter, composed from FSL's typed lifecycle
    /// operations. The driver supplies no libraries (ADR-015 D-1): it does
    /// not yet support compiling a unit's `import`s against caller-supplied
    /// library source. `cancel` is the caller's handle and is passed unchanged
    /// to each FSL lifecycle call.
    fn compile(
        &self,
        source: SourceIdentity,
        path: &str,
        bytes: &[u8],
        package_name: &str,
        packages: &ModelPackageInput,
        limits: SpineLimits,
        cancel: &Cancel,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<(CheckedUnit, AdmittedModels, EmittedUnit), DriverRefusal>;

    /// E5: IR's checked-package reader,
    /// `filament_contract_model::read_checked_package`. The full E4 value remains
    /// available here so E5 adapters can consult its bounded source provisions.
    fn read_package(
        &self,
        emitted: &EmittedUnit,
        limits: CheckedPackageReadLimits,
        evidence: &CheckedPackageEvidence,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> CheckedPackageDispatchResult;

    /// CG's origin-aware conversion of the exact projected descriptor to its
    /// closed backend kind: `BackendKind::from_descriptor`.
    fn backend_kind(&self, descriptor: &NegotiationDescriptor) -> Option<BackendKind>;

    /// E7: `filament_contract_codegen::negotiate_contract_package`, borrowing the
    /// original E5-admitted source alongside its lowered contract package.
    fn negotiate(
        &self,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        envelope: &BackendProviderEnvelope,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<ContractItemSettlement>, Box<ContractNegotiationError>>;

    /// The compiled package's requirement records (`SourceCheckedGraph::requirements()`),
    /// the one source FR-020 projects into CG's typed input.
    #[implements("FR-020-AC-2")]
    fn requirement_records(&self, package: &CheckedPackage) -> RequirementMap {
        package.checker_record().requirements().clone()
    }

    /// The routing step: `fsl_route::routing::route`.
    fn route<'d>(&self, dispositions: &'d [RouteDisposition]) -> Vec<Option<&'d Candidate>>;

    /// CG generation over the routed items:
    /// `filament_contract_codegen::generate_routed`, borrowing that same original source.
    fn generate(
        &self,
        generation: &mut filament_contract_codegen::GenerationContext,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        routed: &[RoutedGenerationItem],
        contexts: &GenerationContexts<'_>,
    ) -> Result<RoutedGeneration, RoutedGenerationError>;
}

/// The production [`Upstream`]: the real FSL and CG functions.
#[derive(Clone, Copy, Debug, Default)]
pub struct FslCg;

impl FslCg {
    /// E4 with a stage-entry observer: `on_stage_entry` runs immediately before each lifecycle
    /// function (parse, select, check, package) with the stage it is about to run, so a caller
    /// can act, for example cancel, exactly at a stage boundary.
    #[allow(clippy::too_many_arguments)]
    pub fn compile_observed(
        &self,
        source: SourceIdentity,
        path: &str,
        bytes: &[u8],
        package_name: &str,
        packages: &ModelPackageInput,
        limits: SpineLimits,
        cancel: &Cancel,
        owner: (&Bounds, &StorageBudget),
        on_stage_entry: &mut dyn FnMut(SpineStage),
    ) -> Result<(CheckedUnit, AdmittedModels, EmittedUnit), DriverRefusal> {
        let (bounds, storage) = owner;
        let request = ParseRequest {
            source: &source,
            path,
            bytes,
        };
        on_stage_entry(SpineStage::Source);
        let parsed = parse(&request, limits.source, cancel)
            .map_err(|failure| driver_refusal(failure, LifecycleOperation::Parse))?
            .into_value();
        on_stage_entry(SpineStage::Intake);
        let models = select(&parsed, packages, limits.model, bounds, storage)
            .map_err(|failure| driver_refusal(failure, LifecycleOperation::Select))?
            .into_value();
        on_stage_entry(SpineStage::Check);
        let checked = check(
            &parsed,
            fsl_replay_spine::spine::UnitCheckOptions::new(
                package_name.to_owned(),
                &models,
                &DependencyInput::default(),
                limits,
                bounds,
                storage,
            ),
        )
        .map_err(|failure| driver_refusal(failure, LifecycleOperation::Check))?
        .into_value();
        on_stage_entry(SpineStage::Emit);
        let emitted = package(&checked, limits.package, cancel)
            .map_err(|failure| driver_refusal(failure, LifecycleOperation::Package))?
            .into_value();
        Ok((checked, models, emitted))
    }
}

impl Upstream for FslCg {
    fn has_abstraction_relation(&self, package: &CheckedPackage) -> bool {
        package.abstraction().is_some()
    }
    fn export_bindings(
        &self,
        package: &CheckedPackage,
        items: &[OccurrenceKey],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<Result<BoundItem, ExportRefusal>>, filament_exact::Stop> {
        fsl_package_read::export::export_bindings(package, items, bounds, storage)
    }
    fn compile(
        &self,
        source: SourceIdentity,
        path: &str,
        bytes: &[u8],
        package_name: &str,
        packages: &ModelPackageInput,
        limits: SpineLimits,
        cancel: &Cancel,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<(CheckedUnit, AdmittedModels, EmittedUnit), DriverRefusal> {
        self.compile_observed(
            source,
            path,
            bytes,
            package_name,
            packages,
            limits,
            cancel,
            (bounds, storage),
            &mut |_| {},
        )
    }

    fn read_package(
        &self,
        emitted: &EmittedUnit,
        limits: CheckedPackageReadLimits,
        evidence: &CheckedPackageEvidence,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> CheckedPackageDispatchResult {
        read_checked_package_bounded(emitted.package().bytes(), limits, evidence, bounds, storage)
    }

    fn backend_kind(&self, descriptor: &NegotiationDescriptor) -> Option<BackendKind> {
        BackendKind::from_descriptor(descriptor)
    }

    fn negotiate(
        &self,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        envelope: &BackendProviderEnvelope,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<ContractItemSettlement>, Box<ContractNegotiationError>> {
        let mut context =
            filament_contract_codegen::GenerationContext::new(bounds.clone(), storage.clone());
        negotiate_contract_package(source, package, positions, &mut context, envelope)
            .map_err(Box::new)
    }

    fn route<'d>(&self, dispositions: &'d [RouteDisposition]) -> Vec<Option<&'d Candidate>> {
        route(dispositions)
    }

    fn generate(
        &self,
        generation: &mut filament_contract_codegen::GenerationContext,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        routed: &[RoutedGenerationItem],
        contexts: &GenerationContexts<'_>,
    ) -> Result<RoutedGeneration, RoutedGenerationError> {
        generate_routed(generation, source, package, positions, routed, contexts)
    }
}

/// Test-only [`Upstream`] that is [`FslCg`] except that generation uses CG's native-integer route
/// (`generate_routed_native`), so tests obtain a genuine native-route harness.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NativeRouteFslCg;

#[cfg(test)]
impl Upstream for NativeRouteFslCg {
    fn has_abstraction_relation(&self, package: &CheckedPackage) -> bool {
        FslCg.has_abstraction_relation(package)
    }
    fn export_bindings(
        &self,
        package: &CheckedPackage,
        items: &[OccurrenceKey],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<Result<BoundItem, ExportRefusal>>, filament_exact::Stop> {
        FslCg.export_bindings(package, items, bounds, storage)
    }
    fn compile(
        &self,
        source: SourceIdentity,
        path: &str,
        bytes: &[u8],
        package_name: &str,
        packages: &ModelPackageInput,
        limits: SpineLimits,
        cancel: &Cancel,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<(CheckedUnit, AdmittedModels, EmittedUnit), DriverRefusal> {
        FslCg.compile(
            source,
            path,
            bytes,
            package_name,
            packages,
            limits,
            cancel,
            bounds,
            storage,
        )
    }
    fn read_package(
        &self,
        emitted: &EmittedUnit,
        limits: CheckedPackageReadLimits,
        evidence: &CheckedPackageEvidence,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> CheckedPackageDispatchResult {
        FslCg.read_package(emitted, limits, evidence, bounds, storage)
    }
    fn backend_kind(&self, descriptor: &NegotiationDescriptor) -> Option<BackendKind> {
        FslCg.backend_kind(descriptor)
    }
    fn negotiate(
        &self,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        envelope: &BackendProviderEnvelope,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<ContractItemSettlement>, Box<ContractNegotiationError>> {
        FslCg.negotiate(source, package, positions, envelope, bounds, storage)
    }
    fn route<'d>(&self, dispositions: &'d [RouteDisposition]) -> Vec<Option<&'d Candidate>> {
        FslCg.route(dispositions)
    }
    fn generate(
        &self,
        generation: &mut filament_contract_codegen::GenerationContext,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[ContractRequestPosition],
        routed: &[RoutedGenerationItem],
        contexts: &GenerationContexts<'_>,
    ) -> Result<RoutedGeneration, RoutedGenerationError> {
        filament_contract_codegen::generate_routed_native(
            generation, source, package, positions, routed, contexts,
        )
    }
}

#[cfg(test)]
mod tests {
    use filament_exact::CancelCause;
    use filament_semantic_value::catalog::InternalFault;
    use fsl_foundation::diagnostic::{LimitExceeded, StageFailure};
    use fsl_foundation::Setting;
    use fsl_replay_spine::spine::CompileRefusal;

    use super::{driver_refusal, DriverFault, DriverRefusal, LifecycleOperation, SpineStage};
    use crate::{DriverStage, OutcomeKind};

    const OPERATIONS: [(LifecycleOperation, SpineStage); 4] = [
        (LifecycleOperation::Parse, SpineStage::Source),
        (LifecycleOperation::Select, SpineStage::Intake),
        (LifecycleOperation::Check, SpineStage::Check),
        (LifecycleOperation::Package, SpineStage::Emit),
    ];

    /// Trace: FR-001-AC-5
    #[test]
    fn lifecycle_faults_retain_details_and_operation_stage() {
        for (operation, expected_stage) in OPERATIONS {
            let expected = InternalFault::new("S3", "test-invariant");
            let refusal = driver_refusal(StageFailure::Fault(expected.clone()), operation);
            assert_eq!(refusal.code(), "runtime_invariant");
            assert_eq!(refusal.kind(), OutcomeKind::Fault);
            assert_eq!(refusal.stage(), DriverStage::Compile(expected_stage));
            let DriverRefusal::Fault(DriverFault::Spine { fault, .. }) = refusal else {
                panic!("a lifecycle fault must stay an internal fault");
            };
            assert_eq!(fault, expected);
        }
    }

    /// Trace: FR-011-AC-2, FR-011-AC-3, FR-011-AC-4.
    #[test]
    fn lifecycle_cancellation_is_incomplete_and_preserves_stage_and_cause() {
        for (operation, expected_stage) in OPERATIONS {
            for cause in [CancelCause::Requested, CancelCause::Deadline] {
                let refusal = driver_refusal(StageFailure::Cancelled(cause), operation);
                assert_eq!(refusal.code(), "cancelled");
                assert_eq!(refusal.kind(), OutcomeKind::Cancelled);
                assert_eq!(refusal.stage(), DriverStage::Compile(expected_stage));
                assert_eq!(
                    refusal.fsl_category(),
                    Some(filament_semantic_value::catalog::Category::Incomplete)
                );
                let DriverRefusal::Cancelled { stage, cause: seen } = refusal else {
                    panic!("FSL cancellation must remain a distinct typed result");
                };
                assert_eq!(stage, expected_stage);
                assert_eq!(seen, cause);
            }
        }
    }

    /// Trace: FR-001-AC-5
    #[test]
    fn lifecycle_size_limits_preserve_fsl_payload_cause_and_field_stage() {
        for (setting, expected_stage, code) in [(
            Setting::S1InputBytes,
            SpineStage::Source,
            "stage_limit_exceeded/input-bytes-exceeded",
        )] {
            let expected = LimitExceeded::new(setting, 8, 9);
            for (operation, _) in OPERATIONS {
                let refusal = driver_refusal(StageFailure::Limit(expected.clone()), operation);
                assert_eq!(refusal.code(), code);
                assert_eq!(refusal.kind(), OutcomeKind::Limit);
                assert_eq!(refusal.stage(), DriverStage::Compile(expected_stage));
                let DriverRefusal::Compile(refusal) = refusal else {
                    panic!("a lifecycle limit must be a compile limit");
                };
                let CompileRefusal::Limit(limit) = *refusal else {
                    panic!("the mapped refusal must retain the limit variant");
                };
                assert_eq!(limit, expected);
            }
        }
    }
}
