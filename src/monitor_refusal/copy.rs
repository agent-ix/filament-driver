// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded copying of supplied native diagnostic axes, without resolution.

use std::{collections::TryReserveError, mem::size_of, sync::Arc};

use filament_contract_model::{CheckedNodeId, CheckedNodePathSegment, CheckedOccurrence};
use filament_exact::{Cancel, CancelCause};
use ix_trace_rs::implements;

use super::MonitorRefusalLocus;
use crate::monitor::MonitorPreparationLimits;

/// A canonical diagnostic copy and its retained logical bytes.
#[derive(Debug)]
pub struct CopiedMonitorLocus {
    /// Original native diagnostic axes, copied without validating their meaning.
    pub locus: MonitorRefusalLocus,
    /// Retained logical allocation bytes, excluding released scratch.
    pub storage: u64,
}

/// Stable categories for bounded diagnostic copying failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MonitorLocusCopyErrorCode {
    /// Logical storage exhausted or its arithmetic overflowed.
    Storage,
    /// Native fallible allocation failed.
    Allocation,
    /// Native text capacity cannot be boxed without possible allocation.
    Capacity,
    /// Caller cancellation.
    Cancelled,
}

impl MonitorLocusCopyErrorCode {
    /// Stable machine-readable category spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Storage => "storage",
            Self::Allocation => "allocation",
            Self::Capacity => "capacity",
            Self::Cancelled => "cancelled",
        }
    }

    /// Complete stable category catalog.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Storage,
            Self::Allocation,
            Self::Capacity,
            Self::Cancelled,
        ]
    }

    /// Decode an exact category spelling; unknown spellings are absent.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::all()
            .iter()
            .copied()
            .find(|candidate| candidate.as_str() == code)
    }
}

/// Operating failures from bounded diagnostic copying; no diagnostic is allocated on failure.
#[derive(Debug, thiserror::Error)]
pub enum MonitorLocusCopyError {
    /// Shared live logical storage allowance exhausted.
    #[error("diagnostic copy storage exhausted ({consumed} + {next} > {limit})")]
    Storage {
        /// Allowance.
        limit: u64,
        /// Current live storage.
        consumed: u64,
        /// Next reservation.
        next: u64,
    },
    /// Original fallible reservation failure.
    #[error("diagnostic copy allocation failed: {0}")]
    Allocation(#[source] TryReserveError),
    /// Text capacity cannot be converted to boxed text without a possible allocation.
    #[error("diagnostic text capacity {actual} differs from requested {requested}")]
    Capacity {
        /// Required exact byte capacity.
        requested: usize,
        /// Allocator-reported capacity.
        actual: usize,
    },
    /// Original caller cancellation cause.
    #[error("diagnostic copy cancelled: {0:?}")]
    Cancelled(CancelCause),
}

impl MonitorLocusCopyError {
    /// Classify this failure without formatting or copying its native cause.
    pub const fn code(&self) -> MonitorLocusCopyErrorCode {
        match self {
            Self::Storage { .. } => MonitorLocusCopyErrorCode::Storage,
            Self::Allocation(_) => MonitorLocusCopyErrorCode::Allocation,
            Self::Capacity { .. } => MonitorLocusCopyErrorCode::Capacity,
            Self::Cancelled(_) => MonitorLocusCopyErrorCode::Cancelled,
        }
    }
}

type Result<T> = std::result::Result<T, MonitorLocusCopyError>;

struct Ledger<'a> {
    limits: MonitorPreparationLimits,
    cancel: &'a Cancel,
    storage: u64,
}

impl Ledger<'_> {
    fn poll(&self) -> Result<()> {
        self.cancel.poll();
        if let Some(cause) = self.cancel.cause() {
            return Err(MonitorLocusCopyError::Cancelled(cause));
        }
        Ok(())
    }

    fn overflow(&self) -> MonitorLocusCopyError {
        MonitorLocusCopyError::Storage {
            limit: self.limits.storage,
            consumed: self.storage,
            next: u64::MAX,
        }
    }

    fn bytes(&mut self, count: usize, width: usize) -> Result<()> {
        self.poll()?;
        let next = count
            .checked_mul(width)
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(|| self.overflow())?;
        if next > self.limits.storage.saturating_sub(self.storage) {
            return Err(MonitorLocusCopyError::Storage {
                limit: self.limits.storage,
                consumed: self.storage,
                next,
            });
        }
        self.storage += next;
        Ok(())
    }

    fn vector<T>(&mut self, count: usize) -> Result<Vec<T>> {
        self.bytes(count, size_of::<T>())?;
        let mut output = Vec::new();
        output
            .try_reserve_exact(count)
            .map_err(MonitorLocusCopyError::Allocation)?;
        self.bytes(output.capacity() - count, size_of::<T>())?;
        Ok(output)
    }

    fn text(&mut self, text: &Arc<str>) -> Result<Arc<str>> {
        self.poll()?;
        self.bytes(text.len(), 1)?;
        Ok(Arc::clone(text))
    }

    fn grow_pending(&mut self, pending: &mut Vec<&CheckedNodeId>) -> Result<()> {
        if pending.len() < pending.capacity() {
            return Ok(());
        }
        // Observe cancellation before any reservation or mutation.
        self.poll()?;
        let before = pending.capacity();
        let additional = before.max(1);
        let requested = before
            .checked_add(additional)
            .ok_or_else(|| self.overflow())?;
        self.bytes(additional, size_of::<&CheckedNodeId>())?;
        pending
            .try_reserve_exact(additional)
            .map_err(MonitorLocusCopyError::Allocation)?;
        self.bytes(pending.capacity() - requested, size_of::<&CheckedNodeId>())?;
        Ok(())
    }

    fn shared(&mut self, root: &CheckedNodeId) -> Result<()> {
        let mut pending = self.vector::<&CheckedNodeId>(1)?;
        pending.push(root);
        while let Some(node) = pending.pop() {
            self.poll()?;
            self.bytes(1, size_of::<CheckedNodeId>())?;
            self.bytes(node.package.len(), 1)?;
            self.poll()?;
            self.poll()?;
            self.bytes(node.path.capacity(), size_of::<CheckedNodePathSegment>())?;
            for segment in &node.path {
                self.poll()?;
                match segment {
                    CheckedNodePathSegment::Name(name) => {
                        self.bytes(name.len(), 1)?;
                    }
                    CheckedNodePathSegment::Index(_) | CheckedNodePathSegment::Operand(_) => {
                        self.poll()?
                    }
                    CheckedNodePathSegment::Dependency { package, .. } => {
                        self.bytes(package.len(), 1)?;
                        self.poll()?
                    }
                    CheckedNodePathSegment::Node(child) => {
                        self.poll()?;
                        if pending.len() == pending.capacity() {
                            self.grow_pending(&mut pending)?;
                        }
                        pending.push(child);
                    }
                }
            }
        }
        let scratch = pending
            .capacity()
            .checked_mul(size_of::<&CheckedNodeId>())
            .ok_or_else(|| self.overflow())?;
        drop(pending);
        self.storage -= u64::try_from(scratch).map_err(|_| self.overflow())?;
        Ok(())
    }

    #[implements("FR-016-AC-10", "FR-016-AC-11")]
    fn node(&mut self, node: &CheckedNodeId) -> Result<CheckedNodeId> {
        self.poll()?;
        let package = self.text(&node.package)?;
        self.poll()?;
        self.poll()?;
        let mut path = self.vector(node.path.len())?;
        for segment in &node.path {
            self.poll()?;
            path.push(match segment {
                CheckedNodePathSegment::Name(name) => {
                    CheckedNodePathSegment::Name(self.text(name)?)
                }
                CheckedNodePathSegment::Index(index) => {
                    self.poll()?;
                    CheckedNodePathSegment::Index(*index)
                }
                CheckedNodePathSegment::Operand(slot) => {
                    self.poll()?;
                    CheckedNodePathSegment::Operand(*slot)
                }
                CheckedNodePathSegment::Dependency { package, node } => {
                    let package = self.text(package)?;
                    self.poll()?;
                    CheckedNodePathSegment::Dependency {
                        package,
                        node: *node,
                    }
                }
                CheckedNodePathSegment::Node(child) => {
                    self.poll()?;
                    self.shared(child)?;
                    CheckedNodePathSegment::Node(Arc::clone(child))
                }
            });
        }
        Ok(CheckedNodeId {
            package,
            path,
            ordinal: node.ordinal,
        })
    }
}

#[cfg(test)]
fn exact_text_capacity(requested: usize, actual: usize) -> Result<()> {
    if requested != actual {
        return Err(MonitorLocusCopyError::Capacity { requested, actual });
    }
    Ok(())
}

/// Copy already resolved native axes under the caller's live storage limit.
///
/// This makes no admission, membership or path-validity claim. Existing constructors,
/// native operation copying and outer preparation errors remain outside this receipt.
pub fn copy_monitor_locus(
    node: &CheckedNodeId,
    structural_key: &CheckedNodeId,
    body_path: &[usize],
    occurrence: Option<&CheckedOccurrence>,
    limits: MonitorPreparationLimits,
    cancel: &Cancel,
) -> Result<CopiedMonitorLocus> {
    let mut ledger = Ledger {
        limits,
        cancel,
        storage: 0,
    };
    ledger.poll()?;
    ledger.poll()?; // locus record
    let node = ledger.node(node)?;
    let structural_key = ledger.node(structural_key)?;
    ledger.poll()?;
    let mut path = ledger.vector(body_path.len())?;
    for index in body_path {
        ledger.poll()?;
        path.push(*index);
    }
    ledger.poll()?; // optional occurrence tag
    let occurrence = match occurrence {
        Some(value) => {
            ledger.poll()?;
            ledger.poll()?;
            Some(CheckedOccurrence {
                role: value.role.clone(),
                ordinal: value.ordinal,
            })
        }
        None => None,
    };
    Ok(CopiedMonitorLocus {
        locus: MonitorRefusalLocus {
            node,
            structural_key,
            body_path: path,
            occurrence,
        },
        storage: ledger.storage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[trace("FR-016-AC-10", "FR-016-AC-11")]
    #[test]
    fn current_owner_boundary_operand_copy_preserves_axis_and_storage() {
        let cancel = Cancel::new();
        let limits = MonitorPreparationLimits {
            value_occurrences: u64::MAX,
            storage: u64::MAX,
        };
        let node = CheckedNodeId {
            package: "pkg".into(),
            path: vec![
                CheckedNodePathSegment::Operand(7),
                CheckedNodePathSegment::Node(Arc::new(CheckedNodeId {
                    package: "pkg".into(),
                    path: vec![CheckedNodePathSegment::Operand(9)],
                    ordinal: 0,
                })),
            ],
            ordinal: 0,
        };
        let copied = copy_monitor_locus(&node, &node, &[], None, limits, &cancel)
            .expect("copy original slot axes");
        assert_eq!(copied.locus.node, node);
        assert_eq!(copied.locus.structural_key, node);
        let indexed = CheckedNodeId {
            path: vec![
                CheckedNodePathSegment::Index(7),
                CheckedNodePathSegment::Node(Arc::new(CheckedNodeId {
                    package: "pkg".into(),
                    path: vec![CheckedNodePathSegment::Index(9)],
                    ordinal: 0,
                })),
            ],
            package: node.package.clone(),
            ordinal: node.ordinal,
        };
        let comparison = copy_monitor_locus(&indexed, &indexed, &[], None, limits, &cancel)
            .expect("copy original indices");
        assert_eq!(copied.storage, comparison.storage);
    }

    #[trace("FR-016-AC-11")]
    #[test]
    fn capacity_refusal_precedes_box_conversion() {
        assert!(matches!(
            exact_text_capacity(3, 4),
            Err(MonitorLocusCopyError::Capacity {
                requested: 3,
                actual: 4
            })
        ));
        assert!(exact_text_capacity(3, 3).is_ok());
    }

    #[test]
    #[trace("FR-016-AC-10", "FR-016-AC-11")]
    fn overflow_and_native_reservation_failure_are_distinct() {
        let cancel = Cancel::new();
        let mut ledger = Ledger {
            limits: MonitorPreparationLimits {
                value_occurrences: u64::MAX,
                storage: u64::MAX,
            },
            cancel: &cancel,
            storage: 0,
        };
        assert!(matches!(
            ledger.bytes(usize::MAX, 2),
            Err(MonitorLocusCopyError::Storage { next: u64::MAX, .. })
        ));
        assert_eq!(ledger.storage, 0);
        // u8 logical charge fits, but Vec's native isize capacity bound refuses.
        assert!(matches!(
            ledger.vector::<u8>(usize::MAX),
            Err(MonitorLocusCopyError::Allocation(_))
        ));
    }
    #[test]
    #[trace("FR-016-AC-10", "FR-016-AC-11")]
    fn denied_frontier_relocation_changes_no_allocation_or_storage() {
        let node = CheckedNodeId {
            package: "".into(),
            path: Vec::new(),
            ordinal: 0,
        };
        let mut pending = vec![&node; 8];
        let pointer = pending.as_ptr();
        let capacity = pending.capacity();
        let cancel = Cancel::new();
        let mut ledger = Ledger {
            limits: MonitorPreparationLimits {
                value_occurrences: u64::MAX,
                storage: 64,
            },
            cancel: &cancel,
            storage: 64,
        };
        let error = ledger.grow_pending(&mut pending).unwrap_err();
        assert!(matches!(
            error,
            MonitorLocusCopyError::Storage {
                limit: 64,
                consumed: 64,
                ..
            }
        ));
        assert_eq!(pending.as_ptr(), pointer);
        assert_eq!(pending.capacity(), capacity);
        assert_eq!(pending.len(), 8);
        assert!(pending.iter().all(|entry| std::ptr::eq(*entry, &node)));
        assert_eq!(ledger.storage, 64);
    }

    #[test]
    #[trace("FR-016-AC-10", "FR-016-AC-11")]
    fn operating_error_catalog_classifies_native_failures_without_formatting() {
        use MonitorLocusCopyErrorCode as Code;
        let cancel = Cancel::new();
        let mut ledger = Ledger {
            limits: MonitorPreparationLimits {
                value_occurrences: 0,
                storage: 0,
            },
            cancel: &cancel,
            storage: 0,
        };
        let storage = ledger.bytes(1, 1).unwrap_err();
        ledger.limits = MonitorPreparationLimits {
            value_occurrences: u64::MAX,
            storage: u64::MAX,
        };
        let allocation = ledger.vector::<u8>(usize::MAX).unwrap_err();
        cancel.cancel(CancelCause::Deadline);
        let cancelled = ledger.poll().unwrap_err();
        let errors = [
            (storage, Code::Storage),
            (allocation, Code::Allocation),
            (exact_text_capacity(1, 2).unwrap_err(), Code::Capacity),
            (cancelled, Code::Cancelled),
        ];
        assert_eq!(
            Code::all()
                .iter()
                .map(|code| code.as_str())
                .collect::<Vec<_>>(),
            ["storage", "allocation", "capacity", "cancelled"]
        );
        assert_eq!(errors.len(), Code::all().len());
        for (error, expected) in errors {
            assert_eq!(error.code(), expected);
            assert_eq!(Code::from_code(expected.as_str()), Some(expected));
        }
        assert_eq!(Code::from_code("Work"), None);
        assert_eq!(Code::from_code("unknown"), None);
        assert_eq!(Code::from_code(""), None);
    }
}
