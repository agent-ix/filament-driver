// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned state-clause target association and E-9 request preparation.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use filament_contract_codegen::replay::state_clause::{
    StateClauseReplay, StateClauseReplayError, StateClauseReplayInputs,
    StateClauseReplayPreparation,
};
use filament_contract_codegen::InvariantReplayInputs;
use filament_contract_model::TemporalBinding;
use fsl_foundation::SourceIdentity;
use fsl_replay_base::outcome::call_site_refusal::CallSiteRefusal;
use fsl_replay_base::shared_wire::request_clocks::RequestClocks;
use fsl_replay_spine::spine::{DependencyInput, DependencyInputRefusal, SuppliedLibrary};
use ix_trace_rs::implements;

use crate::{Driven, DriverFault, DriverRefusal};

static CALL_SITE_CONTEXT: OnceLock<fsl_replay_spine::spine::call_site::CallSiteContext> =
    OnceLock::new();

fn call_site_context() -> &'static fsl_replay_spine::spine::call_site::CallSiteContext {
    CALL_SITE_CONTEXT.get_or_init(fsl_replay_spine::spine::call_site::CallSiteContext::new)
}

/// Why a state-clause replay could not be associated with the retained driver run.
#[derive(Debug, thiserror::Error)]
pub enum StateClauseReplayFailure {
    /// FSL refused the supplied dependency selection before call-site selection.
    #[error(transparent)]
    Dependencies(DependencyInputRefusal),
    /// FSL refused to parse the supplied domain-package documents before call-site selection.
    #[error("domain package intake refused: {0:?}")]
    ModelIntake(Box<fsl_semantics_model::model::normalize::ModelRefusal>),
    /// FSL refused typed state-clause target selection.
    #[error(transparent)]
    CallSite(Box<CallSiteRefusal>),
    /// The selected clause is not associated with the retained driver run.
    #[error(transparent)]
    Driver(Box<DriverRefusal>),
    /// CG refused state-clause request preparation; the complete typed payload is unchanged.
    #[error(transparent)]
    Codegen(StateClauseReplayError),
}

/// Stable ownership classification for a state-clause preparation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StateClauseReplayFailureCode {
    /// FSL dependency admission refused.
    Dependencies,
    /// FSL domain-package intake refused.
    ModelIntake,
    /// FSL typed state-clause selection refused.
    CallSite,
    /// The driver detected a broken retained association.
    RuntimeInvariant,
    /// CG state-clause preparation refused.
    Codegen,
}

impl StateClauseReplayFailureCode {
    /// The stable boundary code; native details remain on [`StateClauseReplayFailure`].
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dependencies => "state_clause_dependencies",
            Self::ModelIntake => "state_clause_model_intake",
            Self::CallSite => "state_clause_call_site",
            Self::RuntimeInvariant => "runtime_invariant",
            Self::Codegen => "state_clause_codegen",
        }
    }

    /// Every stable state-clause preparation boundary code.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Dependencies,
            Self::ModelIntake,
            Self::CallSite,
            Self::RuntimeInvariant,
            Self::Codegen,
        ]
    }

    /// Parses a stable boundary code.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::all()
            .iter()
            .copied()
            .find(|candidate| candidate.as_str() == code)
    }
}

impl StateClauseReplayFailure {
    /// The stable ownership code, without interpreting any native message.
    pub fn code(&self) -> StateClauseReplayFailureCode {
        match self {
            Self::Dependencies(_) => StateClauseReplayFailureCode::Dependencies,
            Self::ModelIntake(_) => StateClauseReplayFailureCode::ModelIntake,
            Self::CallSite(_) => StateClauseReplayFailureCode::CallSite,
            Self::Driver(_) => StateClauseReplayFailureCode::RuntimeInvariant,
            Self::Codegen(_) => StateClauseReplayFailureCode::Codegen,
        }
    }
}

impl Driven {
    /// Prepares a state-clause E-9 request using FSL's typed selected target.
    ///
    /// The request index binds the FSL-selected clause occurrence to this run's private original
    /// request inventory and generated CG item. `inputs.package` must be the same admitted package
    /// and its source, package documents, and dependencies must reproduce this run's emission.
    ///
    /// # Errors
    /// Returns the unchanged FSL or CG refusal, or a driver `runtime_invariant` fault for a
    /// missing or mismatched package, request index, node, occurrence, or generated item.
    #[implements("FR-009-AC-32")]
    pub fn prepare_state_clause_replay(
        &self,
        mut inputs: StateClauseReplayInputs<'_>,
        request_index: usize,
    ) -> Result<StateClauseReplayPreparation, StateClauseReplayFailure> {
        let dependencies = DependencyInput::new(
            inputs
                .run
                .dependencies
                .iter()
                .map(|dependency| SuppliedLibrary {
                    identity: dependency.identity.clone(),
                    source: SourceIdentity::new(
                        &dependency.source.authority,
                        &dependency.source.identity,
                    ),
                    path: dependency.source.identity.clone(),
                    bytes: dependency.source.bytes.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .map_err(StateClauseReplayFailure::Dependencies)?;
        let clocks = request_clocks(self.checked().temporal_bindings())?;
        let packages = fsl_model_intake::package_input(
            inputs
                .packages
                .iter()
                .map(|document| document.bytes.as_slice()),
        )
        .map_err(|failure| StateClauseReplayFailure::ModelIntake(Box::new(failure)))?;
        let located = call_site_context()
            .call_site::<fsl_package_write::UseEmissionBudget, _>(
                SourceIdentity::new(&inputs.run.source.authority, &inputs.run.source.identity),
                fsl_replay_spine::spine::call_site::CallSiteUnit::new(
                    inputs.run.package_name.clone(),
                    &inputs.run.source.identity,
                    &inputs.run.source.bytes,
                ),
                &packages,
                &dependencies,
                &clocks,
                &inputs.clause,
            )
            .map_err(StateClauseReplayFailure::CallSite)?;
        let mismatch = || {
            StateClauseReplayFailure::Driver(Box::new(DriverRefusal::Fault(
                DriverFault::FrameReplayAssociation,
            )))
        };
        let original = self.replay_item(request_index).ok_or_else(mismatch)?;
        let generated = self
            .generation()
            .items
            .iter()
            .find(|item| item.request_index == request_index)
            .ok_or_else(mismatch)?;
        let structural_node = inputs
            .package
            .structural_key(inputs.clause_node)
            .and_then(|id| fsl_package_write::wire_id::structural_key(id).ok());
        if inputs.package != self.checked()
            || located.package != self.emitted().bytes()
            || original.index().get() != request_index
            || original.occurrence() != &located.site.occurrence
            || original.node() != &located.site.node
            || generated.request_index != request_index
            || structural_node.as_ref() != Some(&located.site.node)
            || located.site.name != inputs.clause.0
        {
            return Err(mismatch());
        }
        inputs.clause =
            fsl_replay_base::outcome::call_site_refusal::ClauseName(located.site.name.clone());
        StateClauseReplay::new(inputs)
            .map_err(StateClauseReplayFailure::Codegen)
            .and_then(|replay| {
                replay
                    .prepare_e9()
                    .map_err(StateClauseReplayFailure::Codegen)
            })
    }

    /// Prepares an invariant E-9 request using FSL's typed selected clause target.
    ///
    /// The request index binds the FSL-selected invariant occurrence to this run's private
    /// original request inventory and generated CG item, using the same admitted package,
    /// structural node and occurrence checks as operation state-clause replay.
    #[implements("FR-009-AC-32")]
    pub fn prepare_invariant_replay(
        &self,
        mut inputs: InvariantReplayInputs<'_>,
        request_index: usize,
    ) -> Result<StateClauseReplayPreparation, StateClauseReplayFailure> {
        let dependencies = DependencyInput::new(
            inputs
                .run
                .dependencies
                .iter()
                .map(|dependency| SuppliedLibrary {
                    identity: dependency.identity.clone(),
                    source: SourceIdentity::new(
                        &dependency.source.authority,
                        &dependency.source.identity,
                    ),
                    path: dependency.source.identity.clone(),
                    bytes: dependency.source.bytes.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .map_err(StateClauseReplayFailure::Dependencies)?;
        let clocks = request_clocks(self.checked().temporal_bindings())?;
        let packages = fsl_model_intake::package_input(
            inputs
                .packages
                .iter()
                .map(|document| document.bytes.as_slice()),
        )
        .map_err(|failure| StateClauseReplayFailure::ModelIntake(Box::new(failure)))?;
        let located = call_site_context()
            .call_site::<fsl_package_write::UseEmissionBudget, _>(
                SourceIdentity::new(&inputs.run.source.authority, &inputs.run.source.identity),
                fsl_replay_spine::spine::call_site::CallSiteUnit::new(
                    inputs.run.package_name.clone(),
                    &inputs.run.source.identity,
                    &inputs.run.source.bytes,
                ),
                &packages,
                &dependencies,
                &clocks,
                &inputs.clause,
            )
            .map_err(StateClauseReplayFailure::CallSite)?;
        let mismatch = || {
            StateClauseReplayFailure::Driver(Box::new(DriverRefusal::Fault(
                DriverFault::FrameReplayAssociation,
            )))
        };
        let original = self.replay_item(request_index).ok_or_else(mismatch)?;
        let generated = self
            .generation()
            .items
            .iter()
            .find(|item| item.request_index == request_index)
            .ok_or_else(mismatch)?;
        let structural_node = inputs
            .package
            .structural_key(inputs.clause_node)
            .and_then(|id| fsl_package_write::wire_id::structural_key(id).ok());
        if inputs.package != self.checked()
            || located.package != self.emitted().bytes()
            || original.index().get() != request_index
            || original.occurrence() != &located.site.occurrence
            || original.node() != &located.site.node
            || generated.request_index != request_index
            || structural_node.as_ref() != Some(&located.site.node)
            || located.site.name != inputs.clause.0
        {
            return Err(mismatch());
        }
        inputs.clause =
            fsl_replay_base::outcome::call_site_refusal::ClauseName(located.site.name.clone());
        StateClauseReplay::new_invariant(inputs)
            .map_err(StateClauseReplayFailure::Codegen)?
            .prepare_e9()
            .map_err(StateClauseReplayFailure::Codegen)
    }
}

fn request_clocks(
    rows: Option<&[TemporalBinding]>,
) -> Result<RequestClocks, StateClauseReplayFailure> {
    let mut members = BTreeMap::new();
    for row in rows.unwrap_or_default() {
        if fsl_package_write::is_model_binding_name(&row.clock_name) {
            continue;
        }
        members
            .entry(row.clock_name.to_string())
            .or_insert_with(|| row.clock.clone());
    }
    RequestClocks::new(members).map_err(|_| {
        StateClauseReplayFailure::Driver(Box::new(DriverRefusal::Fault(
            DriverFault::FrameReplayAssociation,
        )))
    })
}
