// SPDX-License-Identifier: AGPL-3.0-or-later
//! The canonical `TypeEnvironment` of a prepared program, built only from the
//! producer rows IR admitted in the selected closure.

use std::collections::BTreeMap;

use filament_contract_model::{
    CheckedNodeId, CheckedPackageV2, CheckedRational, SelectedMonitorTypeClosure,
};
use filament_exact::{Bounds, Cancel, StorageBudget};
use filament_exact::{Integer, NodeKey, Rational, ValueType};
use filament_semantic_value::{
    declaration::{
        CompositeDeclaration, CompositeShape, FieldDeclaration, TypeEnvironment,
        TypeEnvironmentLimits, UnionMemberDeclaration,
    },
    quantity::UnitTable,
    unit::{DimensionNode, NominalDeclaration, UnitGraph, UnitNode},
};
use ix_trace_rs::implements;

use super::{
    budget::Budget, closure::ClosureFacts, MonitorPreparationError as Error,
    MonitorPreparationLimits,
};

#[cfg(test)]
mod tests;

fn unsupported_source_type(package: &CheckedPackageV2, node: &CheckedNodeId) -> Error {
    let Some(kind) = package.node_kind(node) else {
        return Error::InvalidAdmittedScalar {
            node: Box::new(node.clone()),
        };
    };
    match crate::monitor_refusal::unsupported_at(package, node, &[], kind, None) {
        Ok(payload) => Error::Unsupported(Box::new(payload)),
        Err(error) => Error::Internal(error),
    }
}

#[implements("FR-019-AC-2")]
fn qualified_name(segments: &[Box<str>], budget: &mut Budget<'_>) -> Result<String, Error> {
    let bytes = segments
        .iter()
        .fold(segments.len().saturating_sub(1), |bytes, segment| {
            bytes.saturating_add(segment.len())
        });
    budget.reserve_storage(bytes)?;
    Ok(segments.join("."))
}

#[implements("FR-019-AC-2")]
fn source_record_fields(
    package: &CheckedPackageV2,
    record: &filament_contract_model::SelectedSourceRecordRow,
    budget: &mut Budget<'_>,
) -> Result<Vec<FieldDeclaration>, Error> {
    budget.reserve_capacity::<FieldDeclaration>(record.members.len())?;
    budget.reserve_storage(
        record
            .members
            .iter()
            .fold(0usize, |bytes, member| {
                bytes.saturating_add(member.admitted_name.len())
            }),
    )?;
    record
        .members
        .iter()
        .map(|member| {
            let value_type = member
                .value_type
                .clone()
                .ok_or_else(|| unsupported_source_type(package, &record.structural_node))?;
            Ok(FieldDeclaration::new(
                member.admitted_name.as_ref(),
                value_type,
                member.presence,
            ))
        })
        .collect()
}

#[implements("FR-019-AC-2")]
pub(super) fn rational(
    value: &CheckedRational,
    budget: &mut Budget<'_>,
) -> Result<Rational, Error> {
    budget.reserve_storage(
        value
            .numerator
            .len()
            .saturating_add(value.denominator.len()),
    )?;
    let part = |text: &str| text.parse::<Integer>().map_err(|_| Error::Rational);
    Rational::new(part(&value.numerator)?, part(&value.denominator)?).map_err(|_| Error::Rational)
}

#[implements("FR-019-AC-2")]
fn units(
    closure: &SelectedMonitorTypeClosure<'_>,
    budget: &mut Budget<'_>,
) -> Result<UnitTable, Error> {
    let declarations = closure.model_types();
    let mut dimensions = BTreeMap::new();
    for dimension in declarations.dimensions() {
        budget.reserve_capacity::<(NodeKey, Integer)>(dimension.terms.len())?;
        let mut terms = Vec::with_capacity(dimension.terms.len());
        for term in &dimension.terms {
            let exponent = term
                .exponent
                .parse::<Integer>()
                .map_err(|_| Error::Rational)?;
            terms.push((
                super::lowering::key::own_key(&term.dimension_node_id, budget)?,
                exponent,
            ));
        }
        let key = super::lowering::key::own_key(&dimension.structural_node, budget)?;
        let node = DimensionNode::checked(terms, NominalDeclaration::default())
            .map_err(|cause| Error::UnitGraph(Box::new(format!("{cause:?}"))))?;
        budget.reserve_storage(std::mem::size_of::<(NodeKey, DimensionNode)>() + 3 * std::mem::size_of::<usize>())?;
        dimensions.insert(key, node);
    }
    let mut nodes: BTreeMap<NodeKey, UnitNode> = BTreeMap::new();
    let all = declarations
        .units()
        .iter()
        .map(|u| {
            (
                &u.structural_node,
                &u.dimension_node,
                &u.target_node,
                &u.scale,
                &u.offset,
            )
        })
        .chain(declarations.model_units().iter().map(|u| {
            (
                &u.structural_node,
                &u.dimension_node,
                &u.target_node,
                &u.scale,
                &u.offset,
            )
        }));
    for (node, dimension, target, scale, offset) in all {
        let target = match target {
            Some(target) => Some(super::lowering::key::own_key(target, budget)?),
            None => None,
        };
        let unit = UnitNode::checked(
            super::lowering::key::own_key(dimension, budget)?,
            target,
            rational(scale, budget)?,
            rational(offset, budget)?,
            NominalDeclaration::default(),
        )
        .map_err(|cause| Error::UnitGraph(Box::new(format!("{cause:?}"))))?;
        budget.reserve_storage(std::mem::size_of::<(NodeKey, UnitNode)>() + 3 * std::mem::size_of::<usize>())?;
        nodes.insert(super::lowering::key::own_key(node, budget)?, unit);
    }
    let graph = UnitGraph::from_checked_nodes(&dimensions, &nodes)
        .map_err(|cause| Error::UnitGraph(Box::new(format!("{cause:?}"))))?;
    Ok(UnitTable::declared(&graph))
}

/// Build the retained type environment: source records, tuples and unions from
/// the admitted producer rows, and the closure's unit table.
/// `package` is the closure's original admitted owner, used for typed source
/// diagnostics when a clock-bearing declaration has no runtime value form.
pub fn build_type_environment(
    package: &CheckedPackageV2,
    closure: &SelectedMonitorTypeClosure<'_>,
    facts: &ClosureFacts<'_>,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<TypeEnvironment, Error> {
    build_type_environment_with_lease_owner(
        package,
        closure,
        facts,
        limits,
        cancel,
        bounds,
        storage,
        super::budget::LeaseOwner::default(),
    )
}

#[implements("FR-019-AC-2")]
pub(super) fn build_type_environment_with_lease_owner(
    package: &CheckedPackageV2,
    closure: &SelectedMonitorTypeClosure<'_>,
    facts: &ClosureFacts<'_>,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
    bounds: &Bounds,
    storage: &StorageBudget,
    lease_owner: super::budget::LeaseOwner,
) -> Result<TypeEnvironment, Error> {
    let mut budget = Budget::with_lease_owner(
        limits,
        cancel,
        bounds.clone(),
        storage.clone(),
        lease_owner,
    );
    let composite_count = facts
        .source_records
        .len()
        .saturating_add(facts.source_tuples.len())
        .saturating_add(facts.source_unions.len());
    budget.reserve_capacity::<CompositeDeclaration>(composite_count)?;
    let mut composites = Vec::with_capacity(composite_count);
    for record in facts.source_records {
        let fields = source_record_fields(package, record, &mut budget)?;
        composites.push(CompositeDeclaration::new(
            record.record_key.clone(),
            qualified_name(&record.qualified_declaration, &mut budget)?,
            CompositeShape::Record(fields),
        ));
    }
    for tuple in facts.source_tuples {
        budget.reserve_capacity::<ValueType>(tuple.positions.len())?;
        composites.push(CompositeDeclaration::new(
            tuple.type_handle.clone(),
            qualified_name(&tuple.qualified_declaration, &mut budget)?,
            CompositeShape::Tuple(
                tuple
                    .positions
                    .iter()
                    .map(|p| {
                        p.value_type
                            .clone()
                            .ok_or_else(|| unsupported_source_type(package, &tuple.structural_node))
                    })
                    .collect::<Result<Vec<ValueType>, Error>>()?,
            ),
        ));
    }
    for union in facts.source_unions {
        if union
            .members
            .iter()
            .any(|member| !member.clock_payload.is_empty())
        {
            return Err(unsupported_source_type(package, &union.structural_node));
        }
        budget.reserve_capacity::<UnionMemberDeclaration>(union.members.len())?;
        budget.reserve_storage(
            union
                .members
                .iter()
                .map(|member| member.member.identifier().len())
                .fold(0usize, usize::saturating_add),
        )?;
        let members = union
            .members
            .iter()
            .map(|member| {
                UnionMemberDeclaration::from_verified(member.member.clone(), member.payload.clone())
            })
            .collect();
        composites.push(CompositeDeclaration::new(
            union.type_handle.clone(),
            qualified_name(&union.qualified_declaration, &mut budget)?,
            CompositeShape::Union(members),
        ));
    }
    let table = units(closure, &mut budget)?;
    let environment = TypeEnvironment::bounded_with_cancel(
        composites,
        [],
        // The environment keeps its own value limits; monitor preparation's
        // shared bounds are applied to its native reads and retained storage.
        TypeEnvironmentLimits::default(),
        cancel,
    )
    .map_err(|failure| Error::TypeEnvironment(Box::new(failure)))?;
    Ok(environment.with_units(table))
}
