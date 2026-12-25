// SPDX-License-Identifier: AGPL-3.0-or-later
//! E5 (ADR-011 §2.1): the E4 v2 bytes handed to IR's checked-package reader,
//! The complete E4
//! value remains available through admission for bounded diagnostic sources.

use filament_contract_model::{
    CheckedPackageDispatchResult, CheckedPackageReadLimits, CheckedPackageV2,
};
use filament_exact::{Bounds, Stop, StorageBudget};
use ix_trace_rs::implements;

use fsl_replay_engine::spine::admission_evidence;
use fsl_replay_spine::spine::{AdmittedModels, CheckedUnit, EmittedUnit, RunRefusal};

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
                stage: fsl_replay_base::outcome::spine_stage::SpineStage::Emit,
                cause,
            },
            refusal => DriverRefusal::FslAdmissionEvidence(Box::new(refusal)),
        })?;
    let package = match upstream.read_package(
        emitted,
        CheckedPackageReadLimits::bounded(),
        &evidence,
        bounds,
        storage,
    ) {
        CheckedPackageDispatchResult::AdmittedV2(package) => *package,
        CheckedPackageDispatchResult::Refused(refusal) => {
            return Err(DriverRefusal::Fault(DriverFault::HandoffRefused(Box::new(
                refusal,
            ))));
        }
        CheckedPackageDispatchResult::CatalogUnavailable(native) => {
            return Err(DriverRefusal::HandoffCatalogUnavailable(native));
        }
        CheckedPackageDispatchResult::Incomplete(incomplete) => {
            return Err(DriverRefusal::HandoffLimit(incomplete));
        }
        CheckedPackageDispatchResult::Stopped(stop) => {
            return Err(match stop {
                Stop::Cancelled { cause } => DriverRefusal::Cancelled {
                    stage: fsl_replay_base::outcome::spine_stage::SpineStage::Emit,
                    cause,
                },
                stop => DriverRefusal::HandoffStopped(stop),
            });
        }
    };
    Ok(package)
}
