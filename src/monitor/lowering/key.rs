// SPDX-License-Identifier: AGPL-3.0-or-later
//! Iterative conversion of original structural fields through the native key constructor.

use filament_contract_model::{CheckedNodeId, CheckedNodePathSegment};
use filament_exact::{NodeKey, NodeKeyConstructionError, PathSegment};
use ix_trace_rs::implements;

use super::{storage, Budget, Error};

struct Frame<'a> {
    source: &'a CheckedNodeId,
    next: usize,
    path: Vec<PathSegment>,
    path_storage: usize,
}

/// Driver-owned scratch, text and path storage is charged before allocation.
/// The native owner reports its own internal reservation requests through the
/// canonical constructor hook; its policy refusal is returned unchanged.
#[implements("FR-019-AC-2")]
pub(in crate::monitor) fn own_key(
    source: &CheckedNodeId,
    budget: &mut Budget<'_>,
) -> Result<NodeKey, Error> {
    let mut key_budget = budget.scratch_scope();
    let mut frames = Vec::new();
    let mut frame_storage = 0;
    storage::push_scratch(
        &mut frames,
        Frame {
            source,
            next: 0,
            path: Vec::new(),
            path_storage: 0,
        },
        &mut key_budget,
        &mut frame_storage,
    )?;
    while let Some(frame) = frames.last_mut() {
        key_budget.visit(1)?;
        if let Some(segment) = frame.source.path.get(frame.next) {
            frame.next += 1;
            match segment {
                CheckedNodePathSegment::Name(name) => {
                    let name = storage::text(name, &mut key_budget)?;
                    storage::push_scratch(
                        &mut frame.path,
                        PathSegment::Text(name),
                        &mut key_budget,
                        &mut frame.path_storage,
                    )?;
                }
                CheckedNodePathSegment::Node(child) => {
                    let child = child.as_ref();
                    storage::push_scratch(
                        &mut frames,
                        Frame {
                            source: child,
                            next: 0,
                            path: Vec::new(),
                            path_storage: 0,
                        },
                        &mut key_budget,
                        &mut frame_storage,
                    )?;
                }
                CheckedNodePathSegment::Index(_)
                | CheckedNodePathSegment::Operand(_)
                | CheckedNodePathSegment::Dependency { .. } => {
                    return Err(Error::InvalidAdmittedScalar {
                        node: Box::new(source.clone()),
                    });
                }
            }
        } else {
            let Some(frame) = frames.pop() else {
                return Err(Error::InvalidAdmittedScalar {
                    node: Box::new(source.clone()),
                });
            };
            let package = storage::text(&frame.source.package, &mut key_budget)?;
            let key =
                NodeKey::try_new_with(package, frame.path, frame.source.ordinal, &mut |bytes| {
                    key_budget.reserve_storage(bytes)
                })
                .map_err(|error| match error {
                    NodeKeyConstructionError::Policy(error) => error,
                    NodeKeyConstructionError::Construction(error) => Error::Key(error),
                })?;
            // Scratch leases remain local to this conversion and drop with
            // its worklists; owned text and nested keys retain request leases.
            if let Some(parent) = frames.last_mut() {
                storage::push_scratch(
                    &mut parent.path,
                    PathSegment::Node(key),
                    &mut key_budget,
                    &mut parent.path_storage,
                )?;
            } else {
                drop(frames);
                return Ok(key);
            }
        }
    }
    Err(Error::InvalidAdmittedScalar {
        node: Box::new(source.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::MonitorPreparationLimits;
    use filament_exact::Cancel;

    #[ix_trace_rs::trace("FR-016-AC-10", "FR-016-AC-11")]
    #[test]
    fn current_owner_boundary_raw_axes_cannot_become_structural_keys() {
        let cancel = Cancel::new();
        for segment in [
            CheckedNodePathSegment::Operand(0),
            CheckedNodePathSegment::Index(0),
        ] {
            let original = CheckedNodeId {
                package: "pkg".into(),
                path: vec![segment],
                ordinal: 0,
            };
            let mut budget = Budget::new(
                MonitorPreparationLimits {
                    value_occurrences: u64::MAX,
                    storage: u64::MAX,
                },
                &cancel,
            );
            assert!(
                matches!(own_key(&original, &mut budget), Err(Error::InvalidAdmittedScalar { node }) if node.as_ref() == &original)
            );
        }
    }
}
