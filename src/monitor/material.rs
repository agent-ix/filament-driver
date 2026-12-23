// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded borrowed material walks; structural keys never use recursive Serde.

use filament_contract_model::{
    CheckedArtifactRef, CheckedNodeId, CheckedNodePathSegment, CheckedPackageLockV2,
    CheckedRational, CheckedSelection, CheckedSourceMapEntry, ClockConfiguration, ClockExactNumber,
    TemporalBinding,
};

use filament_exact::{NodeKey, PathSegmentView};

use super::{budget::Budget, MonitorPreparationError};

type ReadResult = Result<(), MonitorPreparationError>;

/// The closed set of material inspected by this preparation phase.
///
/// Material inspection does not charge by byte or representation shape. The
/// caller-owned value bounds apply per operation; storage remains
/// separately bounded for the iterative structural-key worklist.
pub(super) trait Material {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult;
}

impl Material for str {
    fn inspect_material(&self, _budget: &mut Budget<'_>) -> ReadResult {
        Ok(())
    }
}

impl<T: Material + ?Sized> Material for Box<T> {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.as_ref().inspect_material(budget)
    }
}

impl Material for CheckedNodeId {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        let mut pending = Vec::new();
        let storage_before = budget.scratch_storage();
        let inspected = (|| {
            budget.push_scratch_key(&mut pending, self)?;
            while let Some(node) = pending.pop() {
                node.package.inspect_material(budget)?;
                for segment in &node.path {
                    match segment {
                        CheckedNodePathSegment::Name(name) => name.inspect_material(budget)?,
                        CheckedNodePathSegment::Index(_) | CheckedNodePathSegment::Operand(_) => {}
                        CheckedNodePathSegment::Dependency { package, .. } => {
                            package.inspect_material(budget)?;
                        }
                        CheckedNodePathSegment::Node(child) => {
                            budget.push_scratch_key(&mut pending, child)?;
                        }
                    }
                }
            }
            Ok(())
        })();
        drop(pending);
        budget.release_scratch(storage_before)?;
        inspected
    }
}

impl Material for NodeKey {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        let mut pending = Vec::new();
        let storage_before = budget.scratch_storage();
        let inspected = (|| {
            budget.push_scratch_key(&mut pending, self.view())?;
            while let Some(node) = pending.pop() {
                node.package().inspect_material(budget)?;
                for segment in node.path() {
                    match segment {
                        PathSegmentView::Text(text) => text.inspect_material(budget)?,
                        PathSegmentView::Node(child) => {
                            budget.push_scratch_key(&mut pending, child)?
                        }
                    }
                }
            }
            Ok(())
        })();
        drop(pending);
        budget.release_scratch(storage_before)?;
        inspected
    }
}

impl Material for CheckedArtifactRef {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.authority.inspect_material(budget)?;
        self.identity.inspect_material(budget)
    }
}

impl Material for CheckedSelection {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.definition.inspect_material(budget)
    }
}

impl Material for CheckedPackageLockV2 {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        for source in &self.sources {
            source.authority.inspect_material(budget)?;
            source.identity.inspect_material(budget)?;
        }
        self.edition.inspect_material(budget)?;
        for profile in &self.profile_selections {
            profile.inspect_material(budget)?;
        }
        for definition in &self.definition_selections {
            definition.inspect_material(budget)?;
        }
        for feature in &self.required_features {
            feature.inspect_material(budget)?;
        }
        for dependency in &self.dependency_selections {
            dependency.identity.inspect_material(budget)?;
        }
        if let Some(rows) = &self.refinement_internals {
            for row in rows {
                row.refinement.inspect_material(budget)?;
                for class in &row.internal {
                    class.inspect_material(budget)?;
                }
            }
        }
        Ok(())
    }
}

impl Material for CheckedSourceMapEntry {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.node_id.inspect_material(budget)?;
        for region in &self.regions {
            region.source.authority.inspect_material(budget)?;
            region.source.identity.inspect_material(budget)?;
        }
        Ok(())
    }
}

impl Material for CheckedRational {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.numerator.inspect_material(budget)?;
        self.denominator.inspect_material(budget)
    }
}

impl Material for ClockExactNumber {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        match self {
            Self::Integer { decimal } => decimal.inspect_material(budget),
            Self::Rational {
                numerator,
                denominator,
            } => {
                numerator.inspect_material(budget)?;
                denominator.inspect_material(budget)
            }
        }
    }
}

impl Material for TemporalBinding {
    fn inspect_material(&self, budget: &mut Budget<'_>) -> ReadResult {
        self.declaration.inspect_material(budget)?;
        self.clock_name.inspect_material(budget)?;
        match &self.clock {
            ClockConfiguration::EventPosition { sequence_authority } => {
                sequence_authority.inspect_material(budget)
            }
            ClockConfiguration::FixedSample {
                epoch,
                period,
                unit,
            } => {
                epoch.inspect_material(budget)?;
                period.inspect_material(budget)?;
                unit.inspect_material(budget)
            }
            ClockConfiguration::TimestampedEvent { timestamp_unit } => {
                timestamp_unit.inspect_material(budget)
            }
            ClockConfiguration::Timed { unit } => unit.inspect_material(budget),
        }?;
        if let Some(source) = &self.source_unit {
            source.authority.inspect_material(budget)?;
            source.identity.inspect_material(budget)?;
        }
        Ok(())
    }
}
