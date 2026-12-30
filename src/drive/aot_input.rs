// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bind the original checked handoff for native AOT generation.

use filament_exact::{Bounds, Origin, Role, Stop, StorageBudget};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_command::command::GeneratePackageInputs;
use fsl_package_base::{DependencyJoinRefusal, NativeJoinFailure};
use fsl_package_read::analysis_view::{AnalysisView, ValueFunction};
use fsl_package_read::bare_world::BareWorld;
use fsl_package_read::{BarePackage, BareSelectionFailure, BareSupply};
use ix_trace_rs::implements;

/// A package-only value function with its selected identity and exact handoff.
pub struct AdmittedAotFunction<'a> {
    handoff: &'a GeneratePackageInputs,
    /// Checked root package with its already admitted dependency and witness rows.
    pub package: BarePackage<'a>,
    /// The package-owned object and type world.
    pub world: BareWorld,
    /// The selected checked value function.
    pub function: ValueFunction,
    /// The declaration occurrence that binds the generated entry.
    pub occurrence: OccurrenceKey,
}

/// The checked handoff could not furnish the requested AOT entry.
#[derive(Debug, thiserror::Error)]
pub enum AotInputRefusal {
    /// No uniquely selected pure value function carried the name.
    #[error("no checked AOT value function named {0}")]
    UnknownFunction(String),
    /// The selected declaration had no admitted structural key.
    #[error("the checked AOT function has no structural identity")]
    MissingIdentity,
    /// The exact admitted dependency closure failed to join.
    #[error("AOT dependency join did not complete: {0:?}")]
    Dependencies(Box<DependencyJoinRefusal>),
    /// The package-keyed witness rows failed to join.
    #[error("AOT witness join did not complete: {0:?}")]
    Witness(Box<NativeJoinFailure>),
    /// The checked package's local type and object authority failed to read.
    #[error("AOT package world did not complete: {0:?}")]
    World(Box<BareSelectionFailure>),
    /// The original caller's bound or cancellation stopped identity preparation.
    #[error("AOT identity preparation stopped: {0:?}")]
    Stopped(Stop),
}

impl<'a> AdmittedAotFunction<'a> {
    /// Bind the selected entry from the existing strict checked-package handoff.
    ///
    /// # Errors
    ///
    /// Refuses a non-function selection or an incomplete checked authority.
    #[implements("FSpec-FR-834-AC-32")]
    pub fn select(
        handoff: &'a GeneratePackageInputs,
        name: &str,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, AotInputRefusal> {
        let package = BarePackage::new(handoff.package())
            .with_canonical_bytes(handoff.package_bytes())
            .with_dependency_artifacts(handoff.dependencies(), bounds, storage)
            .map_err(|error| AotInputRefusal::Dependencies(Box::new(error)))?
            .with_supply(
                BareSupply {
                    identities: handoff.identity_rows(),
                    equality: handoff.equality_rows(),
                },
                bounds,
                storage,
            )
            .map_err(|error| AotInputRefusal::Witness(Box::new(error)))?;
        let unknown = || AotInputRefusal::UnknownFunction(name.to_owned());
        if package.claim_name(name).is_some() {
            return Err(unknown());
        }
        let function = package.value_function(name).ok_or_else(unknown)?;
        let node = package
            .node_key(&function.node, bounds, storage)
            .map_err(AotInputRefusal::Stopped)?
            .ok_or(AotInputRefusal::MissingIdentity)?;
        let role = Role::construct(
            function.declaration.role.as_wire().to_owned(),
            bounds,
            storage,
        )
        .map_err(AotInputRefusal::Stopped)?;
        let origin = Origin::construct(role, function.declaration.ordinal, bounds, storage)
            .map_err(AotInputRefusal::Stopped)?;
        let world = package
            .world_with_source_objects(bounds, storage)
            .map_err(|error| AotInputRefusal::World(Box::new(error)))?;
        Ok(Self {
            handoff,
            package,
            world,
            function,
            occurrence: OccurrenceKey::new(node, origin),
        })
    }

    /// The checked handoff, retaining the exact package and witness bytes,
    /// admitted dependency artifacts, model inputs, and extension catalog.
    pub fn handoff(&self) -> &'a GeneratePackageInputs {
        self.handoff
    }
}
