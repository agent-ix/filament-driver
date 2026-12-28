// SPDX-License-Identifier: AGPL-3.0-or-later
//! E5 (ADR-011 §2.1): the E4 v2 bytes handed to IR's checked-package reader,
//! The complete E4
//! value remains available through admission for bounded diagnostic sources.

use filament_contract_model::{
    CheckedPackageDispatchResult, CheckedPackageReadLimits, CheckedPackageV2,
};
use filament_exact::{Bounds, Stop, StorageBudget};
use fsl_command::command::{GenerateSourceHandoff, GenerateSourceHandoffRefusal};
use fsl_replay_base::outcome::spine_stage::SpineStage;
use ix_trace_rs::implements;

use filament_semantic_value::catalog::InternalFault;
use fsl_replay_engine::spine::admission_evidence;
use fsl_replay_spine::spine::{
    AdmittedModels, CheckedUnit, EmittedDependencyRefusal, EmittedUnit, RunRefusal,
};

use crate::{DriverFault, DriverRefusal, Upstream};

/// Read `emitted` through IR's reader.
#[implements("FR-001-AC-9", "FR-001-AC-25")]
pub(crate) fn handoff(
    upstream: &impl Upstream,
    models: &AdmittedModels,
    checked: &CheckedUnit,
    emitted: &EmittedUnit,
    imports: fsl_package_base::V2ReadLimits,
    emit: fsl_package_base::EmitLimits,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<CheckedPackageV2, DriverRefusal> {
    let evidence = admission_evidence(models, checked, emitted, imports, emit, bounds.cancel())
        .map_err(|refusal| match *refusal {
            RunRefusal::Cancelled(cause) => DriverRefusal::Cancelled {
                stage: SpineStage::Emit,
                cause,
            },
            refusal => DriverRefusal::FslAdmissionEvidence(Box::new(refusal)),
        })?;
    admit_result(upstream.read_package(
        emitted,
        CheckedPackageReadLimits::bounded(),
        &evidence,
        bounds,
        storage,
    ))
}

/// Preserve the shared read's typed stops and reader diagnostics.
fn admit_result(result: CheckedPackageDispatchResult) -> Result<CheckedPackageV2, DriverRefusal> {
    match result {
        CheckedPackageDispatchResult::AdmittedV2(package) => Ok(*package),
        CheckedPackageDispatchResult::Refused(refusal) => Err(DriverRefusal::Fault(
            DriverFault::HandoffRefused(Box::new(refusal)),
        )),
        CheckedPackageDispatchResult::CatalogUnavailable(native) => {
            Err(DriverRefusal::HandoffCatalogUnavailable(native))
        }
        CheckedPackageDispatchResult::Incomplete(incomplete) => {
            Err(DriverRefusal::HandoffLimit(incomplete))
        }
        CheckedPackageDispatchResult::Stopped(stop) => Err(handoff_stop(stop)),
    }
}

fn handoff_stop(stop: Stop) -> DriverRefusal {
    match stop {
        Stop::Cancelled { cause } => DriverRefusal::Cancelled {
            stage: SpineStage::Emit,
            cause,
        },
        stop => DriverRefusal::HandoffStopped(stop),
    }
}

/// Read the source emission through the sealed FSL handoff used by Generate.
#[implements("FR-001-AC-9", "FSpec-FR-834-AC-1")]
pub(crate) fn read_generate_source(
    checked: CheckedUnit,
    emitted: EmittedUnit,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<GenerateSourceHandoff, DriverRefusal> {
    use GenerateSourceHandoffRefusal as Refusal;

    GenerateSourceHandoff::read(checked, emitted, bounds, storage).map_err(|refusal| {
        let fault = |rule| {
            DriverRefusal::Fault(DriverFault::Spine {
                stage: SpineStage::Emit,
                fault: InternalFault::new("E5", rule),
            })
        };
        match refusal {
            Refusal::Stopped(stop)
            | Refusal::Dependencies(EmittedDependencyRefusal::Stopped(stop)) => handoff_stop(stop),
            Refusal::Admission(result) => match admit_result(result) {
                Err(refusal) => refusal,
                Ok(_) => fault("generate-source-refusal-contains-admitted-package"),
            },
            Refusal::ForeignEmission => fault("generate-source-emission-belongs-to-checked-unit"),
            Refusal::ForeignDependencies => {
                fault("generate-source-dependencies-belong-to-checked-unit")
            }
            Refusal::ModelEvidence(_) => fault("domain-package-documents-do-not-conflict"),
            Refusal::Dependencies(_) => {
                fault("dependency-evidence-belongs-to-original-acquisition")
            }
        }
    })
}
