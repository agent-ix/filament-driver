// SPDX-License-Identifier: AGPL-3.0-or-later
//! The runtime `Layout` of a prepared program, derived only from the selected
//! closure and the admitted plan.

use filament_contract_model::{CheckedNodeId, CheckedPackageV2, SelectedMonitorTypeClosure};
use filament_contract_runtime::monitor::{Buffer, Entries, Layout, TypeBinding};
use filament_exact::{Bounds, Cancel, Integer, StorageBudget};
use fsl_analyze::monitor_root::AdmittedPlanAuthority;
use ix_trace_rs::implements;

use super::{
    budget::Budget, lowering::key::own_key, types::rational, MonitorPreparationError as Error,
    MonitorPreparationLimits,
};
use crate::monitor_refusal::{target_mismatch_at, TargetPremise};

fn binding(
    package: &CheckedPackageV2,
    closure: &SelectedMonitorTypeClosure<'_>,
    node: &CheckedNodeId,
    budget: &mut Budget<'_>,
) -> Result<TypeBinding, Error> {
    let projection = closure
        .exact_types()
        .iter()
        .find(|projection| projection.node() == node)
        .ok_or_else(|| Error::InvalidAdmittedEntry {
            node: Box::new(node.clone()),
        })?;
    let original = package
        .structural_key(node)
        .ok_or_else(|| Error::InvalidAdmittedEntry {
            node: Box::new(node.clone()),
        })?;
    Ok(TypeBinding {
        key: own_key(original, budget)?,
        value_type: projection.value_type().clone(),
    })
}

#[implements("FR-019-AC-2")]
fn integer(text: &str, budget: &mut Budget<'_>) -> Result<Integer, Error> {
    budget.reserve_storage(text.len())?;
    text.parse::<Integer>().map_err(|_| Error::Rational)
}

/// Derive the `Layout` for the closure's plan.
///
/// `expected_time_dimension` is the independently resolved base Time
/// dimension; a tick unit of any other dimension is a target mismatch.
pub fn derive_layout(
    package: &CheckedPackageV2,
    authority: &AdmittedPlanAuthority,
    closure: &SelectedMonitorTypeClosure<'_>,
    entries: Entries,
    expected_time_dimension: &CheckedNodeId,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Layout, Error> {
    derive_layout_with_lease_owner(
        package,
        authority,
        closure,
        entries,
        expected_time_dimension,
        limits,
        cancel,
        bounds,
        storage,
        super::budget::LeaseOwner::default(),
    )
}

#[implements("FR-019-AC-2", "FR-019-AC-9")]
pub(super) fn derive_layout_with_lease_owner(
    package: &CheckedPackageV2,
    authority: &AdmittedPlanAuthority,
    closure: &SelectedMonitorTypeClosure<'_>,
    entries: Entries,
    expected_time_dimension: &CheckedNodeId,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
    bounds: &Bounds,
    storage: &StorageBudget,
    lease_owner: super::budget::LeaseOwner,
) -> Result<Layout, Error> {
    let mut budget = Budget::with_lease_owner(
        limits,
        cancel,
        bounds.clone(),
        storage.clone(),
        lease_owner,
    );
    let plan = closure.plan();
    let context = closure.layout_context();
    let dimension = closure.tick_unit_dimension();
    if dimension != expected_time_dimension {
        let mismatch =
            target_mismatch_at(package, plan.node_id(), TargetPremise::TickUnit, None, None)
                .map_err(Error::Internal)?;
        return Err(Error::TargetMismatch(Box::new(mismatch)));
    }
    let state = binding(package, closure, plan.state(), &mut budget)?;
    let results = binding(package, closure, plan.results(), &mut budget)?;
    let step_result = binding(package, closure, plan.on_event().result_type(), &mut budget)?;
    for entry in [plan.on_watermark(), plan.on_gap()] {
        if entry.result_type() != plan.on_event().result_type() {
            return Err(Error::InvalidAdmittedEntry {
                node: Box::new(entry.node_id().clone()),
            });
        }
    }
    if plan.init().result_type() != plan.state() {
        return Err(Error::InvalidAdmittedEntry {
            node: Box::new(plan.init().node_id().clone()),
        });
    }
    budget.reserve_capacity::<Buffer>(plan.buffers().len())?;
    let mut buffers = Vec::with_capacity(plan.buffers().len());
    for buffer in plan.buffers() {
        buffers.push(Buffer {
            owner: own_key(
                package.structural_key(buffer.subformula()).ok_or_else(|| {
                    Error::InvalidAdmittedEntry {
                        node: Box::new(buffer.subformula().clone()),
                    }
                })?,
                &mut budget,
            )?,
            capacity: integer(buffer.capacity(), &mut budget)?,
        });
    }
    let retained_bytes = [
        context.package_lock().len(),
        context.subject().len(),
        context.occurrence().len(),
        context.profile().len(),
        context.clock_binding().len(),
        authority.admitted_order().len(),
        authority.progress_context().len(),
        plan.counter().len(),
    ]
    .into_iter()
    .fold(0usize, usize::saturating_add);
    budget.reserve_storage(std::mem::size_of::<Layout>().saturating_add(retained_bytes))?;
    Ok(Layout {
        root: own_key(context.root_key(), &mut budget)?,
        clause: own_key(context.clause_key(), &mut budget)?,
        package_lock: context.package_lock().into(),
        subject: context.subject().to_owned(),
        occurrence: context.occurrence().into(),
        profile: context.profile().to_owned(),
        clock_binding: context.clock_binding().into(),
        admitted_order: authority.admitted_order().into(),
        progress_context: authority.progress_context().into(),
        state,
        inputs: binding(package, closure, plan.inputs(), &mut budget)?,
        scope: binding(package, closure, plan.scope(), &mut budget)?,
        results,
        step_result,
        entries,
        counter: plan.counter().to_owned(),
        tick_unit: own_key(plan.tick_unit(), &mut budget)?,
        time_dimension: own_key(dimension, &mut budget)?,
        counter_width_bits: plan.counter_width_bits(),
        max_reading_gap: plan.max_reading_gap(),
        max_event_rate: rational(plan.max_event_rate(), &mut budget)?,
        uncertainty: rational(plan.uncertainty(), &mut budget)?,
        buffers,
        activation_capacity: integer(plan.activation_capacity(), &mut budget)?,
    })
}
