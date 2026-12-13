// SPDX-License-Identifier: AGPL-3.0-or-later
//! E5 (ADR-011 §2.1): the E4 v2 bytes handed to IR's checked-package reader,
//! The complete E4
//! value remains available through admission for bounded diagnostic sources.

use filament_contract_model::{
    CheckedPackageDispatchResult, CheckedPackageReadLimits, CheckedPackageV2,
};

use fsl_replay_spine::spine::{AdmittedModels, CheckedUnit, EmittedUnit};
use fsl_replay_engine::spine::admission_evidence;

use crate::{DriverFault, DriverRefusal, Upstream};

/// Read `emitted` through IR's reader.
pub(crate) fn handoff(
    upstream: &impl Upstream,
    models: &AdmittedModels,
    checked: &CheckedUnit,
    emitted: &EmittedUnit,
    imports: fsl_package_base::V2ReadLimits,
    emit: fsl_package_base::EmitLimits,
) -> Result<CheckedPackageV2, DriverRefusal> {
    let evidence = admission_evidence(models, checked, emitted, imports, emit)
        .map_err(DriverRefusal::FslAdmissionEvidence)?;
    let package =
        match upstream.read_package(emitted, CheckedPackageReadLimits::bounded(), &evidence) {
            CheckedPackageDispatchResult::AdmittedV2(package) => *package,
            CheckedPackageDispatchResult::Refused(refusal) => {
                return Err(DriverRefusal::Fault(DriverFault::HandoffRefused(Box::new(
                    refusal,
                ))));
            }
            CheckedPackageDispatchResult::HostAllocationFailed(failure) => {
                return Err(DriverRefusal::Fault(DriverFault::HostAllocationFailed(
                    failure,
                )));
            }
            CheckedPackageDispatchResult::CatalogUnavailable(native) => {
                return Err(DriverRefusal::HandoffCatalogUnavailable(native));
            }
            CheckedPackageDispatchResult::Incomplete(incomplete) => {
                return Err(DriverRefusal::HandoffLimit(incomplete));
            }
        };
    Ok(package)
}
