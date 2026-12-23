// SPDX-License-Identifier: AGPL-3.0-or-later
//! Lowering of the selected monitor's entry bodies and the helper functions
//! they reach, into the runtime's flat function and expression arenas.
//!
//! Every operation is mapped from the admitted operation identity and the
//! admitted node facts; nothing is evaluated and no meaning is supplied by a
//! callback. An operation outside the closed set is a located `Unsupported`.

use std::collections::BTreeMap;
use std::rc::Rc;

use filament_contract_model::{
    CheckedBindingNameKind, CheckedNodeId, CheckedOperationMember, CheckedPackageV2, CheckedTerm,
    LiteralKind, SelectedMonitorTypeClosure,
};
use filament_contract_runtime::monitor::{
    Entries, Expression, ExpressionId, Function, FunctionId, LocalId, Operation,
};
use filament_exact::{Bounds, Cancel, Integer, MemberId, MemberOwner, StorageBudget, ValueType};
use filament_semantic_value::declaration::CheckedEquality;
use ix_trace_rs::implements;

use super::{key, operation, Budget, Error, MonitorPreparationLimits};
use crate::monitor::ClosureFacts;
use crate::monitor_refusal::unsupported_at;

/// Leads the `body_path` of an expression that reads binder slots, followed by
/// those slots in ascending order.
///
/// Invariants: an inline operand's path is `[position]` and never starts with
/// this marker, so the two kinds cannot collide; expressions that read no
/// binder slot keep an empty path, and structurally equal ones are shared
/// within a function (and across functions when they read no argument either).
/// Two binders in one function never share a slot, so equal structural keys
/// under different binders stay distinct `(key, body_path)` pairs.
///
/// IR note: binder identity belongs in the IR structural key; this path is the
/// driver's stopgap for the runtime's per-function `(key, body_path)` uniqueness.
const BINDER_SCOPED: usize = usize::MAX;

/// A conservative upper bound on the native stack one lowering level
/// (`lower`, `application` or `value`, `operands`) occupies.
///
/// One level spans several native frames and the storage allowance is the
/// caller's, so this bounds recursion depth only for callers whose storage
/// limit is small; a generous limit permits depth the native stack may not.
pub const LOWER_FRAME_BYTES: usize = 4096;

/// The lowered arenas and the resolved entry addresses.
pub struct LoweredBodies {
    /// The four entries, as function addresses.
    pub entries: Entries,
    /// The retained function closure.
    pub functions: Vec<Function>,
    /// The retained expression closure.
    pub expressions: Vec<Expression>,
    /// Scratch budget remaining after lowering has discarded its temporary arenas.
    #[cfg(test)]
    pub(in crate::monitor) scratch_storage_after_cleanup: u64,
}

struct Pending<'a> {
    id: FunctionId,
    node: &'a CheckedNodeId,
    entry_key: Option<&'a CheckedNodeId>,
    entry_body: Option<&'a CheckedTerm>,
}

/// What a lowered expression reads, for sharing and binder context.
struct Info {
    closed: bool,
    free: Vec<usize>,
}

struct Scope<'a> {
    name: &'a str,
    level: u64,
    local: LocalId,
}

struct Frame<'a> {
    id: FunctionId,
    leases: super::super::budget::LeaseOwner,
    parameters: Vec<&'a CheckedNodeId>,
    locals: usize,
    scope: Vec<Scope<'a>>,
    memo: BTreeMap<&'a CheckedNodeId, ExpressionId>,
}

struct Lowerer<'a, 'b> {
    package: &'a CheckedPackageV2,
    closure: &'b SelectedMonitorTypeClosure<'a>,
    facts: &'b ClosureFacts<'b>,
    budget: Budget<'b>,
    callees: Vec<&'a CheckedNodeId>,
    queue: Vec<Pending<'a>>,
    expressions: Vec<Expression>,
    info: Vec<Info>,
    shared: BTreeMap<&'a CheckedNodeId, ExpressionId>,
    shared_inline: BTreeMap<(&'a CheckedNodeId, usize), ExpressionId>,
}

#[implements("FR-019-AC-2", "FR-019-AC-10")]
pub(in crate::monitor) fn lower_entries_with_lease_owner<'a>(
    package: &'a CheckedPackageV2,
    closure: &SelectedMonitorTypeClosure<'a>,
    facts: &ClosureFacts<'_>,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
    bounds: &Bounds,
    storage: &StorageBudget,
    lease_owner: super::super::budget::LeaseOwner,
) -> Result<LoweredBodies, Error> {
    let plan = closure.plan();
    let mut lowerer = Lowerer {
        package,
        closure,
        facts,
        budget: Budget::with_lease_owner(
            limits,
            cancel,
            bounds.clone(),
            storage.clone(),
            lease_owner,
        ),
        callees: Vec::new(),
        queue: Vec::new(),
        expressions: Vec::new(),
        info: Vec::new(),
        shared: BTreeMap::new(),
        shared_inline: BTreeMap::new(),
    };
    let entries = [
        plan.init(),
        plan.on_event(),
        plan.on_watermark(),
        plan.on_gap(),
    ];
    for (index, entry) in entries.iter().enumerate() {
        lowerer
            .budget
            .push_scratch_key(&mut lowerer.callees, entry.node_id())?;
        lowerer.budget.push_scratch_key(
            &mut lowerer.queue,
            Pending {
                id: FunctionId(index),
                node: entry.node_id(),
                entry_key: Some(entry.structural_key()),
                entry_body: Some(entry.body()),
            },
        )?;
    }
    let mut functions: Vec<Option<Function>> = Vec::new();
    while let Some(pending) = lowerer.queue.pop() {
        let function = lowerer.function(&pending)?;
        if functions.len() <= pending.id.0 {
            while functions.len() <= pending.id.0 {
                lowerer.budget.push_scratch_key(&mut functions, None)?;
            }
        }
        functions[pending.id.0] = Some(function);
    }
    lowerer
        .budget
        .reserve_capacity::<Function>(functions.len())?;
    let functions = functions
        .into_iter()
        .map(|function| {
            function.ok_or_else(|| Error::InvalidAdmittedEntry {
                node: Box::new(plan.node_id().clone()),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let expressions = std::mem::take(&mut lowerer.expressions);
    lowerer.callees = Vec::new();
    lowerer.queue = Vec::new();
    lowerer.info = Vec::new();
    lowerer.shared = BTreeMap::new();
    lowerer.shared_inline = BTreeMap::new();
    lowerer.budget.release_scratch(0)?;
    #[cfg(test)]
    let scratch_storage_after_cleanup = lowerer.budget.scratch_storage();
    Ok(LoweredBodies {
        entries: Entries {
            init: FunctionId(0),
            on_event: FunctionId(1),
            on_watermark: FunctionId(2),
            on_gap: FunctionId(3),
        },
        functions,
        expressions,
        #[cfg(test)]
        scratch_storage_after_cleanup,
    })
}

fn binding_kind<'t>(
    term: &'t CheckedTerm,
) -> Option<(CheckedBindingNameKind<'t>, &'t CheckedTerm)> {
    match term {
        CheckedTerm::Binding { name, value, .. } => Some((name.kind(), value)),
        _ => None,
    }
}

impl<'a, 'b> Lowerer<'a, 'b> {
    fn invalid(&self, node: &CheckedNodeId) -> Error {
        Error::InvalidAdmittedScalar {
            node: Box::new(node.clone()),
        }
    }

    fn unsupported(&self, node: &CheckedNodeId) -> Error {
        let Some(kind) = self.package.node_kind(node) else {
            return self.invalid(node);
        };
        match unsupported_at(self.package, node, &[], kind, None) {
            Ok(payload) => Error::Unsupported(Box::new(payload)),
            Err(error) => Error::Internal(error),
        }
    }

    fn value_type(&mut self, node: &CheckedNodeId) -> Result<ValueType, Error> {
        self.budget.visit(1)?;
        let projection = self
            .closure
            .exact_types()
            .iter()
            .find(|projection| projection.node() == node)
            .ok_or_else(|| self.invalid(node))?;
        projection
            .value_type()
            .checked_copy(self.budget.bounds(), self.budget.native_storage())
            .map_err(Error::BoundedStop)
    }

    fn semantic_type(&self, node: &CheckedNodeId) -> Result<&'a CheckedNodeId, Error> {
        self.graph_node(node).map(|found| &found.semantic_type)
    }

    fn graph_node(
        &self,
        node: &CheckedNodeId,
    ) -> Result<&'a filament_contract_model::CheckedSemanticNodeV2, Error> {
        self.package
            .resolved_graph()
            .nodes
            .iter()
            .find(|found| &found.node_id == node)
            .ok_or_else(|| self.invalid(node))
    }

    #[implements("FR-019-AC-2")]
    fn callee(&mut self, node: &'a CheckedNodeId) -> Result<FunctionId, Error> {
        if let Some(index) = self.callees.iter().position(|known| *known == node) {
            return Ok(FunctionId(index));
        }
        let id = FunctionId(self.callees.len());
        self.budget.push_scratch_key(&mut self.callees, node)?;
        self.budget.push_scratch_key(
            &mut self.queue,
            Pending {
                id,
                node,
                entry_key: None,
                entry_body: None,
            },
        )?;
        Ok(id)
    }

    #[implements("FR-019-AC-2")]
    fn function(&mut self, pending: &Pending<'a>) -> Result<Function, Error> {
        let frame_leases = self.budget.scratch_owner();
        let (parameters, body) = match pending.entry_body {
            Some(term) => self.entry_shape(pending.node, term, &frame_leases)?,
            None => {
                let read = self
                    .package
                    .source_callable_bounded(
                        pending.node,
                        self.budget.bounds(),
                        self.budget.native_storage(),
                    )
                    .map_err(|error| match error {
                        filament_contract_model::CheckedCallableBoundedError::Refused(error) => {
                            Error::CallableRead(Box::new(error))
                        }
                        filament_contract_model::CheckedCallableBoundedError::Stopped(stop) => {
                            Error::BoundedStop(stop)
                        }
                    })?;
                let callable = read
                    .callable()
                    .ok_or_else(|| self.unsupported(pending.node))?;
                if callable.context.is_some() || callable.frame.is_some() {
                    return Err(self.unsupported(pending.node));
                }
                self.budget.reserve_scratch_capacity_for::<&CheckedNodeId>(
                    callable.parameters.len(),
                    &frame_leases,
                )?;
                let parameters: Vec<&'a CheckedNodeId> = callable
                    .parameters
                    .iter()
                    .map(|parameter| self.graph_node(parameter).map(|found| &found.node_id))
                    .collect::<Result<_, _>>()?;
                let body = &self.graph_node(&callable.body)?.node_id;
                (parameters, body)
            }
        };
        self.budget
            .reserve_capacity::<ValueType>(parameters.len())?;
        let mut types = Vec::with_capacity(parameters.len());
        for parameter in &parameters {
            let semantic = self.semantic_type(parameter)?;
            types.push(self.value_type(semantic)?);
        }
        let mut frame = Frame {
            id: pending.id,
            leases: Rc::clone(&frame_leases),
            parameters,
            locals: 0,
            scope: Vec::new(),
            memo: BTreeMap::new(),
        };
        let body = self.lower(&mut frame, body)?;
        let original = pending
            .entry_key
            .or_else(|| self.package.structural_key(pending.node))
            .ok_or_else(|| self.invalid(pending.node))?;
        let key = key::own_key(original, &mut self.budget)?;
        let function = Function {
            key,
            parameters: types,
            result: self.expressions[body.0]
                .value_type
                .checked_copy(self.budget.bounds(), self.budget.native_storage())
                .map_err(Error::BoundedStop)?,
            body,
        };
        drop(frame);
        Ok(function)
    }

    #[allow(clippy::type_complexity)]
    fn entry_shape(
        &mut self,
        node: &'a CheckedNodeId,
        term: &'a CheckedTerm,
        frame_leases: &super::super::budget::LeaseOwner,
    ) -> Result<(Vec<&'a CheckedNodeId>, &'a CheckedNodeId), Error> {
        let CheckedTerm::Aggregate { members, .. } = term else {
            return Err(Error::InvalidAdmittedEntry {
                node: Box::new(node.clone()),
            });
        };
        let (mut parameters, mut body) = (None, None);
        for member in members {
            match binding_kind(member) {
                Some((
                    CheckedBindingNameKind::Parameters,
                    CheckedTerm::Aggregate { members, .. },
                )) => {
                    self.budget.reserve_scratch_capacity_for::<&CheckedNodeId>(
                        members.len(),
                        frame_leases,
                    )?;
                    let mut list = Vec::with_capacity(members.len());
                    for member in members {
                        let CheckedTerm::Reference { target } = member else {
                            return Err(self.unsupported(node));
                        };
                        list.push(target);
                    }
                    parameters = Some(list);
                }
                Some((CheckedBindingNameKind::Body, CheckedTerm::Reference { target })) => {
                    body = Some(target);
                }
                _ => {}
            }
        }
        match (parameters, body) {
            (Some(parameters), Some(body)) => Ok((parameters, body)),
            _ => Err(Error::InvalidAdmittedEntry {
                node: Box::new(node.clone()),
            }),
        }
    }

    /// A closed expression reads no argument or local, so any function may
    /// share it; the runtime requires such an expression to exist once.
    /// `free` lists the binder slots it reads that it does not itself bind.
    #[implements("FR-019-AC-2")]
    fn analyze(&self, operation: &Operation, free_capacity: usize) -> Info {
        let mut closed = true;
        let mut free: Vec<usize> = Vec::with_capacity(free_capacity);
        let read =
            |id: &ExpressionId, bound: &[usize], free: &mut Vec<usize>, closed: &mut bool| {
                let info = &self.info[id.0];
                *closed &= info.closed;
                free.extend(
                    info.free
                        .iter()
                        .copied()
                        .filter(|slot| !bound.contains(slot)),
                );
            };
        match operation {
            Operation::Literal(_) => {}
            Operation::Argument { .. } => closed = false,
            Operation::Local(local) => {
                closed = false;
                free.push(local.position);
            }
            Operation::Call { arguments: ids, .. }
            | Operation::Tuple { positions: ids }
            | Operation::Union { positions: ids, .. }
            | Operation::Sequence { elements: ids } => {
                ids.iter()
                    .for_each(|id| read(id, &[], &mut free, &mut closed));
            }
            Operation::Record { fields } => {
                fields
                    .iter()
                    .for_each(|(_, id)| read(id, &[], &mut free, &mut closed));
            }
            Operation::SequenceSize { value }
            | Operation::SequenceFlatten { value }
            | Operation::IntegerNegate { value }
            | Operation::BooleanNot { value }
            | Operation::TupleElement { value, .. }
            | Operation::UnionIs { value, .. }
            | Operation::UnionPayload { value, .. }
            | Operation::RecordField { value, .. } => read(value, &[], &mut free, &mut closed),
            Operation::IntegerAdd { left, right }
            | Operation::IntegerSubtract { left, right }
            | Operation::IntegerMultiply { left, right }
            | Operation::IntegerOrder { left, right, .. }
            | Operation::BooleanAnd { left, right }
            | Operation::BooleanOr { left, right }
            | Operation::Equality { left, right, .. } => {
                read(left, &[], &mut free, &mut closed);
                read(right, &[], &mut free, &mut closed);
            }
            Operation::If {
                condition,
                when_true,
                when_false,
            } => {
                for id in [condition, when_true, when_false] {
                    read(id, &[], &mut free, &mut closed);
                }
            }
            Operation::Let {
                binding,
                value,
                body,
            } => {
                closed = false;
                read(value, &[], &mut free, &mut closed);
                read(body, &[binding.position], &mut free, &mut closed);
            }
            Operation::SequenceFold {
                sequence,
                initial,
                accumulator,
                item,
                body,
            } => {
                closed = false;
                read(sequence, &[], &mut free, &mut closed);
                read(initial, &[], &mut free, &mut closed);
                read(
                    body,
                    &[accumulator.position, item.position],
                    &mut free,
                    &mut closed,
                );
            }
            Operation::SequenceMap {
                sequence,
                item,
                body,
            }
            | Operation::SequenceFilter {
                sequence,
                item,
                predicate: body,
            } => {
                closed = false;
                read(sequence, &[], &mut free, &mut closed);
                read(body, &[item.position], &mut free, &mut closed);
            }
        }
        free.sort_unstable();
        free.dedup();
        Info { closed, free }
    }

    #[implements("FR-019-AC-2")]
    fn analysis_capacity(&self, operation: &Operation) -> usize {
        let free = |id: &ExpressionId| self.info[id.0].free.len();
        let sum = |ids: &[ExpressionId]| ids.iter().map(free).fold(0usize, usize::saturating_add);
        match operation {
            Operation::Literal(_) | Operation::Argument { .. } => 0,
            Operation::Local(_) => 1,
            Operation::Call { arguments, .. }
            | Operation::Tuple {
                positions: arguments,
            }
            | Operation::Union {
                positions: arguments,
                ..
            }
            | Operation::Sequence {
                elements: arguments,
            } => sum(arguments),
            Operation::Record { fields } => fields
                .iter()
                .map(|(_, id)| free(id))
                .fold(0usize, usize::saturating_add),
            Operation::SequenceSize { value }
            | Operation::SequenceFlatten { value }
            | Operation::IntegerNegate { value }
            | Operation::BooleanNot { value }
            | Operation::TupleElement { value, .. }
            | Operation::UnionIs { value, .. }
            | Operation::UnionPayload { value, .. }
            | Operation::RecordField { value, .. } => free(value),
            Operation::IntegerAdd { left, right }
            | Operation::IntegerSubtract { left, right }
            | Operation::IntegerMultiply { left, right }
            | Operation::IntegerOrder { left, right, .. }
            | Operation::BooleanAnd { left, right }
            | Operation::BooleanOr { left, right }
            | Operation::Equality { left, right, .. } => free(left).saturating_add(free(right)),
            Operation::If {
                condition,
                when_true,
                when_false,
            } => free(condition)
                .saturating_add(free(when_true))
                .saturating_add(free(when_false)),
            Operation::Let { value, body, .. } => free(value).saturating_add(free(body)),
            Operation::SequenceFold {
                sequence,
                initial,
                body,
                ..
            } => free(sequence)
                .saturating_add(free(initial))
                .saturating_add(free(body)),
            Operation::SequenceMap { sequence, body, .. }
            | Operation::SequenceFilter {
                sequence,
                predicate: body,
                ..
            } => free(sequence).saturating_add(free(body)),
        }
    }

    fn push(
        &mut self,
        node: &'a CheckedNodeId,
        value_type: ValueType,
        operation: Operation,
    ) -> Result<ExpressionId, Error> {
        self.push_at(node, None, value_type, operation)
    }

    #[implements("FR-019-AC-2")]
    fn push_at(
        &mut self,
        node: &'a CheckedNodeId,
        body_path_index: Option<usize>,
        value_type: ValueType,
        operation: Operation,
    ) -> Result<ExpressionId, Error> {
        let original = self
            .package
            .structural_key(node)
            .ok_or_else(|| self.invalid(node))?;
        let key = key::own_key(original, &mut self.budget)?;
        let id = ExpressionId(self.expressions.len());
        let free_capacity = self.analysis_capacity(&operation);
        self.budget
            .reserve_scratch_capacity::<usize>(free_capacity)?;
        let info = self.analyze(&operation, free_capacity);
        let body_path_len = match body_path_index {
            Some(_) => 1,
            None if !info.free.is_empty() => info.free.len().saturating_add(1),
            None => 0,
        };
        self.budget.reserve_capacity::<usize>(body_path_len)?;
        let body_path = if let Some(index) = body_path_index {
            vec![index]
        } else if !info.free.is_empty() {
            std::iter::once(BINDER_SCOPED)
                .chain(info.free.iter().copied())
                .collect()
        } else {
            Vec::new()
        };
        self.budget.push_scratch_key(&mut self.info, info)?;
        self.budget.push_key(
            &mut self.expressions,
            Expression {
                key,
                body_path,
                value_type,
                operation,
            },
        )?;
        Ok(id)
    }

    /// Lower operand terms: a reference is its own node; an inline literal
    /// is located by its position in the parent's argument list.
    #[implements("FR-019-AC-2")]
    fn operands(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
        terms: &'a [CheckedTerm],
        first: usize,
    ) -> Result<Vec<ExpressionId>, Error> {
        self.budget.reserve_capacity::<ExpressionId>(terms.len())?;
        let mut ids = Vec::with_capacity(terms.len());
        for (offset, term) in terms.iter().enumerate() {
            let id = match term {
                CheckedTerm::Reference { target } => self.lower(frame, target)?,
                CheckedTerm::Literal {
                    type_id,
                    value_kind,
                    value,
                } => {
                    self.budget.visit(1)?;
                    let parent = self
                        .package
                        .structural_key(node)
                        .ok_or_else(|| self.invalid(node))?;
                    if let Some(done) = self.shared_inline.get(&(parent, first + offset)) {
                        ids.push(*done);
                        continue;
                    }
                    let value_type = self.value_type(type_id)?;
                    let literal = self.literal(node, value_kind, value)?;
                    self.budget.reserve_capacity::<usize>(1)?;
                    let id = self.push_at(
                        node,
                        Some(first + offset),
                        value_type,
                        Operation::Literal(literal),
                    )?;
                    self.budget.reserve_scratch_storage(
                        std::mem::size_of::<((&CheckedNodeId, usize), ExpressionId)>()
                            + 3 * std::mem::size_of::<usize>(),
                    )?;
                    self.shared_inline.insert((parent, first + offset), id);
                    id
                }
                _ => return Err(self.unsupported(node)),
            };
            ids.push(id);
        }
        Ok(ids)
    }

    #[implements("FR-019-AC-2")]
    fn literal(
        &mut self,
        node: &CheckedNodeId,
        kind: &LiteralKind,
        value: &filament_contract_model::CheckedJson,
    ) -> Result<filament_exact::Value, Error> {
        Ok(match kind {
            LiteralKind::Integer => {
                let text = value
                    .as_str()
                    .or_else(|| value.number_text())
                    .ok_or_else(|| self.invalid(node))?;
                filament_exact::Value::Integer(
                    Integer::parse_canonical(
                        text,
                        self.budget.bounds(),
                        self.budget.native_storage(),
                    )
                    .map_err(|stop| match stop {
                        filament_exact::Stop::Semantic(_) => self.invalid(node),
                        stop => Error::BoundedStop(stop),
                    })?,
                )
            }
            LiteralKind::Boolean => {
                filament_exact::Value::Boolean(value.as_bool().ok_or_else(|| self.invalid(node))?)
            }
            LiteralKind::String => {
                let text = value.as_str().ok_or_else(|| self.invalid(node))?;
                filament_exact::Value::string(
                    text,
                    self.budget.bounds(),
                    self.budget.native_storage(),
                )
                .map_err(Error::BoundedStop)?
            }
            _ => return Err(self.unsupported(node)),
        })
    }

    /// Lower one node. Every recursive path passes through here, so the
    /// recursion depth is bounded by the storage allowance: each level
    /// reserves [`LOWER_FRAME_BYTES`] and a deeper body is a typed storage
    /// stop rather than a stack overflow.
    #[implements("FR-019-AC-2")]
    fn lower(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
    ) -> Result<ExpressionId, Error> {
        let mut frame_budget = self.budget.scratch_scope();
        frame_budget.reserve_scratch_storage(LOWER_FRAME_BYTES)?;
        let lowered = self.lower_node(frame, node);
        frame_budget.release_scratch_storage(LOWER_FRAME_BYTES)?;
        lowered
    }

    #[implements("FR-019-AC-2")]
    fn lower_node(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
    ) -> Result<ExpressionId, Error> {
        self.budget.visit(1)?;
        let structural = self
            .package
            .structural_key(node)
            .ok_or_else(|| self.invalid(node))?;
        if let Some(done) = frame
            .memo
            .get(structural)
            .or_else(|| self.shared.get(structural))
        {
            return Ok(*done);
        }
        let term = self.package.term(node).ok_or_else(|| self.invalid(node))?;
        let id = match term {
            CheckedTerm::Literal {
                type_id,
                value_kind,
                value,
            } => {
                let value_type = self.value_type(type_id)?;
                let literal = self.literal(node, value_kind, value)?;
                self.push(node, value_type, Operation::Literal(literal))?
            }
            CheckedTerm::Application {
                operation,
                arguments,
                result_type,
                ..
            } => self.application(frame, node, operation, arguments, result_type)?,
            CheckedTerm::Aggregate { members, .. } => {
                if let Some((name, level)) = parameter_shape(members) {
                    self.variable(frame, node, &name, level)?
                } else {
                    self.value(frame, node, members)?
                }
            }
            _ => return Err(self.unsupported(node)),
        };
        self.budget.reserve_scratch_storage_for(
            std::mem::size_of::<(&CheckedNodeId, ExpressionId)>()
                + 3 * std::mem::size_of::<usize>(),
            &frame.leases,
        )?;
        frame.memo.insert(structural, id);
        if self.info[id.0].closed {
            self.budget.reserve_scratch_storage(
                std::mem::size_of::<(&CheckedNodeId, ExpressionId)>()
                    + 3 * std::mem::size_of::<usize>(),
            )?;
            self.shared.insert(structural, id);
        }
        Ok(id)
    }

    fn variable(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
        name: &str,
        level: u64,
    ) -> Result<ExpressionId, Error> {
        let semantic = self.semantic_type(node)?;
        let value_type = self.value_type(semantic)?;
        if let Some(position) = frame.parameters.iter().position(|known| *known == node) {
            return self.push(
                node,
                value_type,
                Operation::Argument {
                    function: frame.id,
                    position,
                },
            );
        }
        let local = frame
            .scope
            .iter()
            .rev()
            .find(|scope| scope.name == name && scope.level == level)
            .map(|scope| scope.local)
            .ok_or_else(|| self.invalid(node))?;
        self.push(node, value_type, Operation::Local(local))
    }

    /// Close the binders above `depth`; expressions that read their slots are
    /// valid only inside, so they leave the function's sharing table.
    fn leave(&self, frame: &mut Frame<'a>, depth: usize) {
        let (scope, memo) = (&frame.scope, &mut frame.memo);
        let gone = &scope[depth..];
        memo.retain(|_, id| {
            !self.info[id.0]
                .free
                .iter()
                .any(|slot| gone.iter().any(|scope| scope.local.position == *slot))
        });
        frame.scope.truncate(depth);
    }

    #[implements("FR-019-AC-2")]
    fn bind(&mut self, frame: &mut Frame<'a>, name: &'a str) -> Result<LocalId, Error> {
        let local = LocalId {
            function: frame.id,
            position: frame.locals,
        };
        frame.locals += 1;
        let level = (frame.parameters.len() + frame.scope.len()) as u64;
        self.budget.push_scratch_key_for(
            &frame.leases,
            &mut frame.scope,
            Scope { name, level, local },
        )?;
        Ok(local)
    }

    #[implements("FR-019-AC-2")]
    fn value(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
        members: &'a [CheckedTerm],
    ) -> Result<ExpressionId, Error> {
        let semantic = self.semantic_type(node)?;
        let value_type = self.value_type(semantic)?;
        let facts = self.facts;
        if let Some(row) = facts
            .source_records
            .iter()
            .find(|row| &row.structural_node == semantic)
        {
            // FSL's generated records declare every member required and emit
            // every member (checked against the genuine plan in
            // `monitor_closure.rs`), so a missing binding is an invariant
            // fault, never an absent optional member.
            self.budget
                .reserve_capacity::<(MemberId, ExpressionId)>(row.members.len())?;
            let mut fields = Vec::with_capacity(row.members.len());
            for declared in &row.members {
                let value = members
                    .iter()
                    .find_map(|member| match binding_kind(member) {
                        Some((
                            CheckedBindingNameKind::Other(name),
                            CheckedTerm::Reference { target },
                        )) if name == declared.admitted_name.as_ref() => Some(target),
                        _ => None,
                    })
                    .ok_or_else(|| self.invalid(node))?;
                let member = MemberId::construct(
                    MemberOwner::Node(row.record_key.clone()),
                    declared.admitted_name.to_string(),
                    self.budget.bounds(),
                    self.budget.native_storage(),
                )
                .map_err(|stop| match stop {
                    filament_exact::Stop::Semantic(_) => self.invalid(node),
                    stop => Error::BoundedStop(stop),
                })?;
                fields.push((member, self.lower(frame, value)?));
            }
            return self.push(node, value_type, Operation::Record { fields });
        }
        if facts
            .source_tuples
            .iter()
            .any(|row| &row.structural_node == semantic)
        {
            let positions = self.operands(frame, node, members, 0)?;
            return self.push(node, value_type, Operation::Tuple { positions });
        }
        if let Some(row) = facts
            .source_unions
            .iter()
            .find(|row| &row.structural_node == semantic)
        {
            let [member] = members else {
                return Err(self.invalid(node));
            };
            let Some((
                CheckedBindingNameKind::Other(case),
                CheckedTerm::Aggregate {
                    members: payload, ..
                },
            )) = binding_kind(member)
            else {
                return Err(self.invalid(node));
            };
            let declared = row
                .members
                .iter()
                .find(|declared| declared.member.identifier() == case)
                .ok_or_else(|| self.invalid(node))?;
            self.budget
                .reserve_storage(declared.member.identifier().len())?;
            let positions = self.operands(frame, node, payload, 0)?;
            return self.push(
                node,
                value_type,
                Operation::Union {
                    variant: declared.member.variant().clone(),
                    positions,
                },
            );
        }
        Err(self.unsupported(node))
    }

    #[implements("FR-019-AC-2")]
    fn application(
        &mut self,
        frame: &mut Frame<'a>,
        node: &'a CheckedNodeId,
        operation: &'a filament_contract_model::CheckedApplicationOperation,
        arguments: &'a [CheckedTerm],
        result_type: &'a CheckedNodeId,
    ) -> Result<ExpressionId, Error> {
        let read = operation.read().map_err(Error::OperationRead)?;
        self.budget
            .visit(u64::try_from(arguments.len()).unwrap_or(u64::MAX))?;
        let value_type = self.value_type(result_type)?;
        let operator = match self.package.term(node) {
            Some(CheckedTerm::Application { operator, .. }) => operator,
            _ => return Err(self.invalid(node)),
        };
        let lowered = match read.identity {
            "filament.op.function.call" => {
                let Some((CheckedTerm::Reference { target: callee }, rest)) =
                    arguments.split_first()
                else {
                    return Err(self.unsupported(node));
                };
                let function = self.callee(callee)?;
                let operands = self.operands(frame, node, rest, 1)?;
                Operation::Call {
                    function,
                    arguments: operands,
                }
            }
            "filament.op.control.if" => {
                let [condition, when_true, when_false] =
                    self.operands(frame, node, arguments, 0)?[..]
                else {
                    return Err(self.unsupported(node));
                };
                Operation::If {
                    condition,
                    when_true,
                    when_false,
                }
            }
            "filament.op.control.let" => {
                let [binding, CheckedTerm::Reference { target: body }] = arguments else {
                    return Err(self.unsupported(node));
                };
                let Some((
                    CheckedBindingNameKind::Other(name),
                    CheckedTerm::Reference { target: init },
                )) = binding_kind(binding)
                else {
                    return Err(self.unsupported(node));
                };
                let value = self.lower(frame, init)?;
                let depth = frame.scope.len();
                let binding = self.bind(frame, name)?;
                let body = self.lower(frame, body)?;
                self.leave(frame, depth);
                Operation::Let {
                    binding,
                    value,
                    body,
                }
            }
            "filament.op.collection.sequence" => {
                let elements = self.operands(frame, node, arguments, 0)?;
                Operation::Sequence { elements }
            }
            "filament.op.collection.flatten" | "filament.op.collection.size" => {
                let [value] = self.operands(frame, node, arguments, 0)?[..] else {
                    return Err(self.unsupported(node));
                };
                if read.identity.ends_with("flatten") {
                    Operation::SequenceFlatten { value }
                } else {
                    Operation::SequenceSize { value }
                }
            }
            "filament.op.collection.fold" => {
                let [CheckedTerm::Reference { target: sequence }, binding, CheckedTerm::Reference { target: initial }] =
                    arguments
                else {
                    return Err(self.unsupported(node));
                };
                let Some((
                    CheckedBindingNameKind::Other(accumulator),
                    CheckedTerm::Aggregate { members, .. },
                )) = binding_kind(binding)
                else {
                    return Err(self.unsupported(node));
                };
                let [inner] = &members[..] else {
                    return Err(self.unsupported(node));
                };
                let Some((
                    CheckedBindingNameKind::Other(item),
                    CheckedTerm::Reference { target: body },
                )) = binding_kind(inner)
                else {
                    return Err(self.unsupported(node));
                };
                let sequence = self.lower(frame, sequence)?;
                let initial = self.lower(frame, initial)?;
                let depth = frame.scope.len();
                let accumulator = self.bind(frame, accumulator)?;
                let item = self.bind(frame, item)?;
                let body = self.lower(frame, body)?;
                self.leave(frame, depth);
                Operation::SequenceFold {
                    sequence,
                    initial,
                    accumulator,
                    item,
                    body,
                }
            }
            "filament.op.collection.map" | "filament.op.collection.filter" => {
                let [CheckedTerm::Reference { target: sequence }, binding] = arguments else {
                    return Err(self.unsupported(node));
                };
                let Some((
                    CheckedBindingNameKind::Other(item),
                    CheckedTerm::Reference { target: body },
                )) = binding_kind(binding)
                else {
                    return Err(self.unsupported(node));
                };
                let sequence = self.lower(frame, sequence)?;
                let depth = frame.scope.len();
                let item = self.bind(frame, item)?;
                let body = self.lower(frame, body)?;
                self.leave(frame, depth);
                if read.identity.ends_with("map") {
                    Operation::SequenceMap {
                        sequence,
                        item,
                        body,
                    }
                } else {
                    Operation::SequenceFilter {
                        sequence,
                        item,
                        predicate: body,
                    }
                }
            }
            "filament.op.record.project" => {
                let [value] = self.operands(frame, node, arguments, 0)?[..] else {
                    return Err(self.unsupported(node));
                };
                match read.member {
                    Some(CheckedOperationMember::Field {
                        declaration, name, ..
                    }) => {
                        let row = self
                            .facts
                            .source_records
                            .iter()
                            .find(|row| &row.structural_node == declaration)
                            .ok_or_else(|| self.invalid(node))?;
                        let member = MemberId::construct(
                            MemberOwner::Node(row.record_key.clone()),
                            name.to_string(),
                            self.budget.bounds(),
                            self.budget.native_storage(),
                        )
                        .map_err(|stop| match stop {
                            filament_exact::Stop::Semantic(_) => self.invalid(node),
                            stop => Error::BoundedStop(stop),
                        })?;
                        Operation::RecordField { value, member }
                    }
                    Some(CheckedOperationMember::Position { position, .. }) => {
                        let position = position
                            .to_string()
                            .parse::<usize>()
                            .map_err(|_| self.invalid(node))?;
                        Operation::TupleElement { value, position }
                    }
                    _ => return Err(self.unsupported(node)),
                }
            }
            "filament.op.integer.eq"
            | "filament.op.integer.ne"
            | "filament.op.boolean.eq"
            | "filament.op.boolean.ne" => {
                let [left, right] = self.operands(frame, node, arguments, 0)?[..] else {
                    return Err(self.unsupported(node));
                };
                let decision = self
                    .closure
                    .equalities()
                    .iter()
                    .find(|equality| &equality.id.application == node)
                    .ok_or_else(|| self.unsupported(node))?;
                self.budget
                    .reserve_storage(std::mem::size_of::<CheckedEquality>())?;
                Operation::Equality {
                    left,
                    right,
                    checked: Box::new(
                        CheckedEquality::from_admitted_decision(&decision.decision)
                            .checked_copy(self.budget.bounds(), self.budget.native_storage())
                            .map_err(Error::BoundedStop)?,
                    ),
                }
            }
            _ => {
                let ids = self.operands(frame, node, arguments, 0)?;
                self.budget.reserve_capacity::<ValueType>(ids.len())?;
                let mut types = Vec::with_capacity(ids.len());
                for id in &ids {
                    types.push(
                        self.expressions[id.0]
                            .value_type
                            .checked_copy(self.budget.bounds(), self.budget.native_storage())
                            .map_err(Error::BoundedStop)?,
                    );
                }
                operation::map_application(operator, read, &ids, &types, &value_type)
                    .ok_or_else(|| self.unsupported(node))?
            }
        };
        self.push(node, value_type, lowered)
    }
}

/// A variable node is the closed two-binding aggregate `{name, level}`.
#[implements("FR-019-AC-2")]
fn parameter_shape(members: &[CheckedTerm]) -> Option<(&str, u64)> {
    let [name, level] = members else { return None };
    let (CheckedBindingNameKind::Other("name"), CheckedTerm::Literal { value: name, .. }) =
        binding_kind(name)?
    else {
        return None;
    };
    let (CheckedBindingNameKind::Other("level"), CheckedTerm::Literal { value: level, .. }) =
        binding_kind(level)?
    else {
        return None;
    };
    Some((
        name.as_str()?,
        level
            .as_str()
            .or_else(|| level.number_text())?
            .parse()
            .ok()?,
    ))
}
