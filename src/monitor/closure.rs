// SPDX-License-Identifier: AGPL-3.0-or-later
//! Phases P1 and P3 to P6 of monitor preparation: admit the plan authority and
//! read the selected type closure from one final emission.
//!
//! One caller-owned Bounds and StorageBudget pair flows through FSL authority
//! admission, row adapters and IR closure reading. Nothing here is executable.

use filament_contract_model::{
    CheckedOccurrence, CheckedOccurrenceRole, NativeJoinLocus, NativeJoinLocusSource,
    SelectedMonitorAuthorityRow, SelectedMonitorClosureRows, SelectedMonitorTimeSource,
    SelectedMonitorTypeClosure, SelectedSourceCollectionRow, SelectedSourceRecordRow,
    SelectedSourceTupleRow, SelectedSourceUnionRow,
};
use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
use filament_observation::authority::progress;
use fsl_analyze::monitor_root::{
    AdmittedPlanAuthority, PlanAuthoritySelection, PlanAuthorityValidationCaps, PlanRoot,
};
use fsl_package_read::bare::ReadIdentityRows;
use fsl_package_read::equality_file::ReadEqualityRows;
use ix_trace_rs::implements;

use super::{budget::LeaseOwner, MonitorPreparationError as Error, MonitorPreparationLimits};

/// Owned results of the FSL phases (authority, identity rows, row adapters).
///
/// The IR closure borrows from these, so it is produced by [`Self::read_closure`]
/// inside a scope rather than stored next to them.
pub struct MonitorClosureRows {
    authority: AdmittedPlanAuthority,
    bounds: Bounds,
    storage: StorageBudget,
    leases: LeaseOwner,
    source_collection_leases: LeaseOwner,
    identities: ReadIdentityRows,
    equality: ReadEqualityRows,
    source_collections: Vec<SelectedSourceCollectionRow>,
}

/// The producer rows the closure was read from, for lowering the declarations.
pub struct ClosureFacts<'a> {
    /// Complete selected source records.
    pub source_records: &'a [SelectedSourceRecordRow],
    /// Complete selected source tuples.
    pub source_tuples: &'a [SelectedSourceTupleRow],
    /// Complete selected source sealed unions.
    pub source_unions: &'a [SelectedSourceUnionRow],
}

fn poll(cancel: &Cancel) -> Result<(), Error> {
    cancel.poll();
    match cancel.cause() {
        Some(cause) => Err(Error::Cancelled(cause)),
        None => Ok(()),
    }
}

/// Admit the plan authority and collect the closure rows (P1, P3, P4).
///
/// The strict read of the root's own final emission happens once, inside FSL's
/// `admit_authority`; the driver makes none of its own.
#[implements("FR-019-AC-2", "FR-019-AC-3", "FR-019-AC-5", "FR-019-AC-6")]
pub fn collect_monitor_closure_rows(
    plan_root: PlanRoot,
    selection: PlanAuthoritySelection<'_>,
    progress: Option<progress::View>,
    caps: PlanAuthorityValidationCaps,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
) -> Result<MonitorClosureRows, Error> {
    let mut value_limits = fsl_foundation::setting::default_value_limits();
    value_limits.value_occurrences = limits.value_occurrences;
    let bounds = Bounds::new(value_limits, cancel.clone());
    let storage = StorageBudget::new(StorageClass::Workspace, limits.storage);
    poll(cancel)?;
    let authority = plan_root
        .admit_authority(selection, progress, caps, &bounds, &storage)
        .map_err(|error| Error::Authority(Box::new(error)))?;
    poll(cancel)?;
    let package = authority.admitted_package();
    let emission = authority.root().emission();
    let identities =
        fsl_package_read::source_read::identity_rows(emission, package, &bounds, &storage)
            .map_err(|error| Error::IdentityRows(Box::new(error)))?;
    poll(cancel)?;
    let equality =
        fsl_package_read::source_read::equality_witness(emission, package, &bounds, &storage)?;
    poll(cancel)?;
    let leases = LeaseOwner::default();
    let source_collection_leases = LeaseOwner::default();
    let mut source_collection_budget = super::budget::Budget::with_lease_owner(
        limits,
        cancel,
        bounds.clone(),
        storage.clone(),
        source_collection_leases.clone(),
    );
    let mut source_collections = Vec::new();
    for (index, row) in emission
        .selected_source_collection_rows()
        .iter()
        .enumerate()
    {
        poll(cancel)?;
        let converted = fsl_package_base::selected_source_collection_row_to_ir(
            row,
            &bounds,
            &storage,
            NativeJoinLocus {
                source: NativeJoinLocusSource::AdapterRow(index),
                form: "monitor_source_collection_row",
            },
        )?;
        source_collection_budget.push_key(&mut source_collections, converted)?;
    }
    Ok(MonitorClosureRows {
        authority,
        bounds,
        storage,
        leases,
        source_collection_leases,
        identities,
        equality,
        source_collections,
    })
}

impl MonitorClosureRows {
    /// The admitted authority these rows were read from.
    pub fn authority(&self) -> &AdmittedPlanAuthority {
        &self.authority
    }

    /// The same caller-owned value bounds used across every preparation phase.
    pub fn bounds(&self) -> &Bounds {
        &self.bounds
    }

    /// The same caller-owned live storage owner used across every preparation phase.
    pub fn storage(&self) -> &StorageBudget {
        &self.storage
    }

    /// The request-wide ledger retaining driver-owned leases across phases.
    pub(super) fn lease_owner(&self) -> LeaseOwner {
        self.leases.clone()
    }

    /// Build the authority row (P5) and read the closure (P6), then hand the
    /// closure to `consume` while the borrowed rows are alive.
    pub fn read_closure<R>(
        &mut self,
        cancel: &Cancel,
        consume: impl FnOnce(
            &AdmittedPlanAuthority,
            &SelectedMonitorTypeClosure<'_>,
            &ClosureFacts<'_>,
        ) -> R,
    ) -> Result<R, Error> {
        poll(cancel)?;
        let authority = &self.authority;
        let package = authority.admitted_package();
        let mut plans = package.monitor_plans();
        let (Some(plan), 1) = (plans.next(), 1 + plans.len()) else {
            return Err(Error::MonitorRootCount(package.monitor_plans().len()));
        };
        let emission = authority.root().emission();
        let time_source = match authority.checked_tick_period() {
            Some(period) => SelectedMonitorTimeSource::Tick {
                period: period.clone(),
            },
            None => SelectedMonitorTimeSource::Dense,
        };
        let row = SelectedMonitorAuthorityRow::try_new(
            authority.admission_binding(),
            plan.clause().clone(),
            CheckedOccurrence {
                role: CheckedOccurrenceRole::Claim,
                ordinal: authority
                    .root()
                    .plan()
                    .subject()
                    .occurrence()
                    .origin()
                    .ordinal(),
            },
            time_source,
            authority.admitted_order(),
            authority.progress_context(),
        )
        .map_err(Error::AuthorityRow)?;
        poll(cancel)?;
        let closure = plan
            .project_selected_type_closure_bounded(
                SelectedMonitorClosureRows {
                    declarations: self.identities.declarations(),
                    fields: self.identities.fields(),
                    model_tuples: emission.selected_tuple_declaration_rows(),
                    model_unions: emission.selected_model_union_rows(),
                    source_units: emission.selected_source_unit_rows(),
                    model_enum_declarations: emission.selected_model_enum_declaration_rows(),
                    model_enum_members: emission.selected_model_enum_member_rows(),
                    model_enum_shapes: self.identities.model_enum_shapes(),
                    source_records: self.identities.source_records(),
                    source_tuples: emission.selected_source_tuple_rows(),
                    source_unions: self.identities.source_unions(),
                    source_enums: self.identities.source_enums(),
                    source_collections: &self.source_collections,
                    equality_applications: self.equality.applications(),
                    equality_facts: self.equality.facts(),
                    authority: &row,
                },
                &self.bounds,
                &self.storage,
            )
            .map_err(|error| match error {
                filament_contract_model::SelectedMonitorTypeClosureBoundedError::Refused(error) => {
                    Error::Closure(Box::new(error))
                }
                filament_contract_model::SelectedMonitorTypeClosureBoundedError::Stopped(stop) => {
                    Error::BoundedStop(stop)
                }
            })?;
        let facts = ClosureFacts {
            source_records: self.identities.source_records(),
            source_tuples: emission.selected_source_tuple_rows(),
            source_unions: self.identities.source_unions(),
        };
        let result = consume(authority, &closure, &facts);
        let source_collections = std::mem::take(&mut self.source_collections);
        drop(source_collections);
        self.source_collection_leases = LeaseOwner::default();
        Ok(result)
    }
}
