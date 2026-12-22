// SPDX-License-Identifier: AGPL-3.0-or-later
//! Complete monitor preparation: a genuine FSL plan root becomes a checked
//! runtime `Program` (FR-019).

use filament_contract_model::CheckedNodeId;
use filament_contract_runtime::monitor::{Program, ProgramParts};
use filament_exact::{Cancel, ValueArc};
use filament_observation::authority::progress;
use fsl_analyze::monitor_root::{PlanAuthoritySelection, PlanAuthorityValidationCaps, PlanRoot};
use ix_trace_rs::implements;

use super::closure::collect_monitor_closure_rows;
use super::layout::derive_layout_with_lease_owner;
use super::lowering::lower_entries_with_lease_owner;
use super::types::build_type_environment_with_lease_owner;
use super::{MonitorPreparationError as Error, MonitorPreparationLimits};

#[cfg(test)]
mod tests;

/// A complete program plus the driver's retained storage leases for all
/// preparation allocations that became part of its type, body and layout.
pub struct PreparedMonitorProgram {
    program: ValueArc<Program>,
    _leases: super::budget::LeaseOwner,
}

impl PreparedMonitorProgram {
    /// Build the admitted program while transferring its driver storage owner
    /// into the runtime wrapper that retains the program.
    pub fn build(
        self,
        budget: filament_contract_runtime::monitor::StepBudget,
        cancel: &Cancel,
    ) -> Result<PreparedMonitor, filament_contract_runtime::monitor::MonitorFailure> {
        let monitor = filament_contract_runtime::monitor::build(
            filament_contract_runtime::monitor::BuildPlan {
                program: self.program,
                budget,
            },
            cancel,
        )?;
        Ok(PreparedMonitor {
            monitor,
            _leases: self._leases,
        })
    }
}

/// A built runtime monitor retained together with its driver preparation
/// leases for as long as the executable program remains in use.
pub struct PreparedMonitor {
    monitor: filament_contract_runtime::monitor::Monitor,
    _leases: super::budget::LeaseOwner,
}

impl PreparedMonitor {
    /// Borrow the runtime monitor while its preparation leases remain live.
    pub fn monitor(&self) -> &filament_contract_runtime::monitor::Monitor {
        &self.monitor
    }

    /// Mutably borrow the runtime monitor while its preparation leases remain live.
    pub fn monitor_mut(&mut self) -> &mut filament_contract_runtime::monitor::Monitor {
        &mut self.monitor
    }
}

/// Prepare the one monitor of `plan_root` as a checked runtime program.
///
/// `expected_time_dimension` is the independently resolved base Time
/// dimension; a plan whose tick unit differs is a `target_mismatch`. A
/// refusal here is a typed preparation failure, never a temporal verdict.
#[implements("FR-019-AC-1", "FR-019-AC-2", "FR-019-AC-8")]
pub fn prepare_monitor(
    plan_root: PlanRoot,
    selection: PlanAuthoritySelection<'_>,
    progress: Option<progress::View>,
    caps: PlanAuthorityValidationCaps,
    expected_time_dimension: &CheckedNodeId,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
) -> Result<PreparedMonitorProgram, Error> {
    let mut rows =
        collect_monitor_closure_rows(plan_root, selection, progress, caps, limits, cancel)?;
    let bounds = rows.bounds().clone();
    let storage = rows.storage().clone();
    let lease_owner = rows.lease_owner();
    rows.read_closure(cancel, |authority, closure, facts| {
        let package = authority.admitted_package();
        let types = build_type_environment_with_lease_owner(
            package,
            closure,
            facts,
            limits,
            cancel,
            &bounds,
            &storage,
            lease_owner.clone(),
        )?;
        let bodies = lower_entries_with_lease_owner(
            package,
            closure,
            facts,
            limits,
            cancel,
            &bounds,
            &storage,
            lease_owner.clone(),
        )?;
        let layout = derive_layout_with_lease_owner(
            package,
            authority,
            closure,
            bodies.entries,
            expected_time_dimension,
            limits,
            cancel,
            &bounds,
            &storage,
            lease_owner.clone(),
        )?;
        let program = Program::try_new(
            ProgramParts {
                layout,
                types,
                functions: bodies.functions,
                expressions: bodies.expressions,
            },
            &bounds,
            &storage,
        )
        .map_err(Error::from)?;
        Ok::<_, Error>(PreparedMonitorProgram {
            program,
            _leases: lease_owner,
        })
    })?
}
