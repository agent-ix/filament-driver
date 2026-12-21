// SPDX-License-Identifier: AGPL-3.0-or-later
//! Live storage accounting across retained allocations and key scratch.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, OnceLock,
};

use filament_contract_model::{CheckedNodeId, CheckedNodePathSegment};
use filament_exact::CancelCause;
use ix_trace_rs::trace;

use super::*;

fn key() -> CheckedNodeId {
    CheckedNodeId {
        package: "independent-key".into(),
        path: Vec::new(),
        ordinal: 0,
    }
}

/// Material shape and text length do not change the caller-count bound.
#[trace("FR-019-AC-2")]
#[test]
fn temporal_binding_inspection_counts_one_value_independent_of_its_shape() {
    use filament_contract_model::{CheckedSourceRef, ClockConfiguration, TemporalBinding};

    let cancel = Cancel::new();
    let limits = MonitorPreparationLimits {
        callers: u64::MAX,
        storage: 1_000,
    };
    let mut binding = TemporalBinding {
        declaration: key(),
        occurrence: 0,
        clock_name: "events".into(),
        clock: ClockConfiguration::EventPosition {
            sequence_authority: "events".into(),
        },
        source_unit: None,
        trace: None,
    };
    let mut absent = Budget::new(limits, &cancel);
    absent.inspect(&binding).unwrap();
    binding.source_unit = Some(CheckedSourceRef {
        authority: "agent-ix".into(),
        identity: "declaring".into(),
    });
    let mut present = Budget::new(limits, &cancel);
    present.inspect(&binding).unwrap();
    assert_eq!(absent.callers(), 1);
    assert_eq!(present.callers(), 1);
    let total = present.callers();
    let mut exact = Budget::new(
        MonitorPreparationLimits {
            callers: total,
            ..limits
        },
        &cancel,
    );
    exact.inspect(&binding).unwrap();
    assert_eq!(exact.callers(), total);
    assert_eq!(exact.storage(), 0);
    let mut short = Budget::new(
        MonitorPreparationLimits {
            callers: total - 1,
            ..limits
        },
        &cancel,
    );
    assert!(matches!(
        short.inspect(&binding),
        Err(MonitorPreparationError::CallerCount {
            consumed: 0,
            next: 1,
            ..
        })
    ));
    assert_eq!(
        short.callers(),
        0,
        "denied caller input is not counted as inspected"
    );
    assert_eq!(short.storage(), 0);
}

fn retain_arena(budget: &mut Budget<'_>, bytes: usize) -> Vec<u8> {
    budget.reserve_storage(bytes).unwrap();
    let mut arena = Vec::new();
    arena.try_reserve_exact(bytes).unwrap();
    budget.reserve_storage(arena.capacity() - bytes).unwrap();
    arena
}

#[test]
fn retained_arena_and_key_scratch_share_one_live_limit() {
    let cancel = Cancel::new();
    let slot = size_of::<&CheckedNodeId>();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            callers: u64::MAX,
            storage: 64,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    let retained = budget.storage();
    // Leave precisely one worklist slot alongside an actual retained allocation.
    budget.limits.storage = retained + u64::try_from(slot).unwrap();
    let mut root = key();
    root.path = (0..3)
        .map(|_| CheckedNodePathSegment::Node(Arc::new(key())))
        .collect();
    assert!(matches!(
        budget.inspect(&root),
        Err(MonitorPreparationError::Storage { consumed, next, .. })
            if consumed == retained + u64::try_from(slot).unwrap()
                && next == u64::try_from(slot).unwrap()
    ));
    assert_eq!(budget.storage(), retained);
    assert_eq!(budget.remaining_storage(), u64::try_from(slot).unwrap());
    // Released traversal scratch is reusable; repeated walks do not accumulate it.
    budget.inspect(&key()).unwrap();
    budget.inspect(&key()).unwrap();
    assert_eq!(budget.storage(), retained);
    let bytes = arena.capacity();
    drop(arena);
    budget.release_storage(bytes).unwrap();
    assert_eq!(budget.storage(), 0);
}

#[test]
fn key_caller_count_failure_releases_scratch_and_preserves_retained_storage() {
    let cancel = Cancel::new();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            callers: 2,
            storage: 64,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    let retained = budget.storage();
    assert!(matches!(
        budget.inspect(&key()),
        Err(MonitorPreparationError::CallerCount { consumed: 2, .. })
    ));
    assert_eq!(budget.storage(), retained);
    assert_eq!(budget.callers(), 2);
    assert_eq!(budget.remaining(), 0);
    let bytes = arena.capacity();
    drop(arena);
    budget.release_storage(bytes).unwrap();
}

#[ix_trace_rs::trace("FR-015-AC-15")]
#[test]
fn cancellation_during_key_walk_releases_scratch_with_original_cause() {
    for native in [false, true] {
        let holder = Arc::new(OnceLock::<Cancel>::new());
        let observer_holder = Arc::downgrade(&holder);
        let polls = Arc::new(AtomicUsize::new(0));
        let observer_polls = Arc::clone(&polls);
        let cancel = Cancel::observing(move || {
            if observer_polls.fetch_add(1, Ordering::Relaxed) == 2 {
                observer_holder
                    .upgrade()
                    .unwrap()
                    .get()
                    .unwrap()
                    .cancel(CancelCause::Deadline);
            }
        });
        holder.set(cancel.clone()).unwrap();
        let mut budget = Budget::new(
            MonitorPreparationLimits {
                callers: u64::MAX,
                storage: 64,
            },
            &cancel,
        );
        let arena = retain_arena(&mut budget, 32);
        let retained = budget.storage();
        polls.store(0, Ordering::Relaxed);
        assert!(matches!(
            if native {
                budget.inspect(&native_key())
            } else {
                budget.inspect(&key())
            },
            Err(MonitorPreparationError::Cancelled(CancelCause::Deadline))
        ));
        assert_eq!(budget.callers(), 1); // Root pushed, scratch allocated, then cancelled.
        assert_eq!(budget.storage(), retained);
        let bytes = arena.capacity();
        drop(arena);
        budget.release_storage(bytes).unwrap(); // Cleanup must not poll cancellation.
        assert_eq!(budget.storage(), 0);
    }
}

#[test]
fn denied_reservations_and_invalid_releases_preserve_live_counts() {
    let cancel = Cancel::new();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            callers: 10,
            storage: 32,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    assert!(matches!(
        budget.reserve_storage(1),
        Err(MonitorPreparationError::Storage {
            limit: 32,
            consumed: 32,
            next: 1,
        })
    ));
    assert!(matches!(
        budget.release_storage(33),
        Err(MonitorPreparationError::StorageAccounting {
            reserved: 32,
            released: 33,
        })
    ));
    assert_eq!(budget.storage(), 32);
    cancel.cancel(CancelCause::Requested);
    assert!(matches!(
        budget.reserve_storage(0),
        Err(MonitorPreparationError::Cancelled(CancelCause::Requested))
    ));
    assert_eq!(budget.storage(), 32);
    let bytes = arena.capacity();
    drop(arena);
    budget.release_storage(bytes).unwrap();
    assert_eq!(budget.storage(), 0);
}

fn native_key() -> filament_exact::NodeKey {
    use filament_exact::{NodeKey, PathSegment};
    let child = NodeKey::try_new(
        "child".to_owned(),
        vec![PathSegment::Text("β".to_owned())],
        3,
    )
    .unwrap();
    NodeKey::try_new(
        "root".to_owned(),
        vec![PathSegment::Text("r".to_owned()), PathSegment::Node(child)],
        7,
    )
    .unwrap()
}

#[ix_trace_rs::trace("FR-015-AC-15")]
#[test]
fn native_key_inspection_counts_one_value_and_releases_all_scratch() {
    let key = native_key();
    let cancel = Cancel::new();
    let mut exact = Budget::new(
        MonitorPreparationLimits {
            callers: 3,
            storage: 64,
        },
        &cancel,
    );
    exact.inspect(&key).unwrap();
    assert_eq!(exact.callers(), 3);
    assert_eq!(exact.storage(), 0);
    let mut one_under = Budget::new(
        MonitorPreparationLimits {
            callers: 2,
            storage: 64,
        },
        &cancel,
    );
    assert!(matches!(
        one_under.inspect(&key),
        Err(MonitorPreparationError::CallerCount {
            limit: 2,
            consumed: 2,
            next: 1,
        })
    ));
    assert_eq!(one_under.storage(), 0);
    let mut denied = Budget::new(
        MonitorPreparationLimits {
            callers: 39,
            storage: 0,
        },
        &cancel,
    );
    assert!(matches!(
        denied.inspect(&key),
        Err(MonitorPreparationError::Storage { consumed: 0, .. })
    ));
    assert_eq!(denied.storage(), 0);
}

#[ix_trace_rs::trace("FR-016-AC-10", "FR-016-AC-11")]
#[test]
fn current_owner_boundary_operands_count_as_one_caller_value() {
    let cancel = Cancel::new();
    let node = CheckedNodeId {
        package: "pkg".into(),
        path: vec![CheckedNodePathSegment::Operand(7)],
        ordinal: 0,
    };
    let index = CheckedNodeId {
        package: "pkg".into(),
        path: vec![CheckedNodePathSegment::Index(7)],
        ordinal: 0,
    };
    let limits = MonitorPreparationLimits {
        callers: u64::MAX,
        storage: u64::MAX,
    };
    let mut slot_budget = Budget::new(limits, &cancel);
    let mut index_budget = Budget::new(limits, &cancel);
    slot_budget
        .inspect(&node)
        .expect("inspect native operand slot");
    index_budget
        .inspect(&index)
        .expect("inspect native document index");
    assert_eq!(slot_budget.callers(), index_budget.callers());
    assert_eq!(slot_budget.storage(), 0);
    let mut limited = Budget::new(
        MonitorPreparationLimits {
            callers: slot_budget.callers() - 1,
            ..limits
        },
        &cancel,
    );
    assert!(matches!(
        limited.inspect(&node),
        Err(MonitorPreparationError::CallerCount {
            limit: 1,
            consumed: 1,
            next: 1,
        })
    ));
}
