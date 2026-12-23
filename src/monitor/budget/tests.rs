// SPDX-License-Identifier: AGPL-3.0-or-later
//! Live storage reservations across retained allocations and key scratch.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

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

fn nested_checked_key() -> CheckedNodeId {
    CheckedNodeId {
        package: "independent-key".into(),
        path: vec![CheckedNodePathSegment::Node(Arc::new(key()))],
        ordinal: 1,
    }
}

/// Value occurrences are a per-value size bound, not a traversal work meter.
#[trace("FR-019-AC-2")]
#[test]
fn temporal_binding_inspection_uses_the_configured_value_size_bound() {
    use filament_contract_model::{CheckedSourceRef, ClockConfiguration, TemporalBinding};

    let cancel = Cancel::new();
    let limits = MonitorPreparationLimits {
        value_occurrences: 1,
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
    assert_eq!(absent.value_occurrences(), 1);
    assert_eq!(present.value_occurrences(), 1);
    assert_eq!(present.storage(), 0);
    let mut short = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 0,
            ..limits
        },
        &cancel,
    );
    assert!(matches!(
        short.inspect(&binding),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::ValueLimit { bound: 0, .. }
        ))
    ));
    assert_eq!(
        short.value_occurrences(),
        0,
        "the request keeps its configured size ceiling"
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
#[trace("FR-019-AC-2")]
fn retained_arena_and_key_scratch_share_one_live_limit() {
    let cancel = Cancel::new();
    let slot = size_of::<&CheckedNodeId>();
    let storage_limit = 32 + slot as u64;
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: u64::MAX,
            storage: storage_limit,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    let retained = budget.storage();
    // Leave precisely one pointer-sized slot alongside the retained arena.
    let mut root = key();
    root.path = (0..3)
        .map(|_| CheckedNodePathSegment::Node(Arc::new(key())))
        .collect();
    assert!(matches!(
        budget.inspect(&root),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::Physical(_)
        ))
    ));
    assert_eq!(budget.storage(), retained);
    assert_eq!(budget.remaining_storage(), storage_limit - retained);
    // Released traversal scratch is reusable; repeated walks do not accumulate it.
    budget.inspect(&key()).unwrap();
    budget.inspect(&key()).unwrap();
    assert_eq!(budget.storage(), retained);
    let bytes = arena.capacity();
    drop(arena);
    budget.release_storage(bytes).unwrap();
    assert_eq!(budget.storage(), 0);
}

#[trace("FR-019-AC-2")]
#[test]
fn storage_from_an_earlier_phase_remains_charged_to_later_phase() {
    let cancel = Cancel::new();
    let limits = MonitorPreparationLimits {
        value_occurrences: 1,
        storage: 64,
    };
    let mut values = fsl_foundation::setting::default_value_limits();
    values.value_occurrences = 1;
    let bounds = Bounds::new(values, cancel.clone());
    let storage = StorageBudget::new(StorageClass::Workspace, limits.storage);
    let mut admission = Budget::with_owners(limits, &cancel, bounds.clone(), storage.clone());
    let arena = retain_arena(&mut admission, 32);
    let retained = storage.live();
    let leases = admission.lease_owner().clone();
    drop(admission);
    assert_eq!(
        storage.live(),
        retained,
        "the output owner keeps phase leases"
    );

    let mut lowering =
        Budget::with_lease_owner(limits, &cancel, bounds, storage.clone(), leases.clone());
    lowering
        .reserve_scratch_storage(64 - usize::try_from(retained).unwrap())
        .unwrap();
    assert!(matches!(
        lowering.reserve_scratch_storage(1),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::Physical(_)
        ))
    ));
    assert_eq!(storage.live(), 64);

    drop(lowering);
    assert_eq!(storage.live(), retained, "later phase scratch is released");
    drop(arena);
    drop(leases);
    assert_eq!(storage.live(), 0);
}

#[test]
#[trace("FR-019-AC-2")]
fn scratch_release_does_not_release_retained_output_leases() {
    let cancel = Cancel::new();
    let slot = size_of::<CheckedNodeId>() as u64;
    let limits = MonitorPreparationLimits {
        value_occurrences: 8,
        storage: 32 + slot,
    };
    let storage = StorageBudget::new(StorageClass::Workspace, limits.storage);
    let mut budget = Budget::with_owners(
        limits,
        &cancel,
        Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        ),
        storage.clone(),
    );
    budget.reserve_storage(32).unwrap();
    let before = budget.scratch_storage();
    let mut pending = Vec::new();
    budget.push_scratch_key(&mut pending, key()).unwrap();
    drop(pending);
    let retained = budget.lease_owner();
    budget.release_scratch(before).unwrap();
    assert_eq!(storage.live(), 32);
    assert_eq!(
        retained
            .borrow()
            .iter()
            .map(StorageLease::bytes)
            .sum::<u64>(),
        32
    );
}

#[test]
#[trace("FR-019-AC-2")]
fn retained_vector_capacity_is_refused_before_allocation() {
    let cancel = Cancel::new();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: u64::MAX,
            storage: (std::mem::size_of::<u64>() - 1) as u64,
        },
        &cancel,
    );
    assert!(matches!(
        budget.reserve_capacity::<u64>(1),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::Physical(_)
        ))
    ));
    assert_eq!(budget.storage(), 0);
}

#[test]
#[trace("FR-019-AC-2")]
fn key_inspection_keeps_only_live_storage_charged() {
    let cancel = Cancel::new();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 1,
            storage: 64,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    let retained = budget.storage();
    budget.inspect(&key()).unwrap();
    assert_eq!(budget.storage(), retained);
    assert_eq!(budget.value_occurrences(), 1);
    let bytes = arena.capacity();
    drop(arena);
    budget.release_storage(bytes).unwrap();
}

#[ix_trace_rs::trace("FR-015-AC-15", "FR-019-AC-2")]
#[test]
fn cancellation_during_key_walk_releases_scratch_with_original_cause() {
    for native in [false, true] {
        let storage = StorageBudget::new(StorageClass::Workspace, 64);
        let holder = Arc::new(OnceLock::<Cancel>::new());
        let observer_holder = Arc::downgrade(&holder);
        let observer_storage = storage.clone();
        let retained = Arc::new(AtomicU64::new(0));
        let observer_retained = Arc::clone(&retained);
        let armed = Arc::new(AtomicBool::new(false));
        let observer_armed = Arc::clone(&armed);
        let cancel = Cancel::observing(move || {
            if observer_armed.load(Ordering::Acquire)
                && observer_storage.live() > observer_retained.load(Ordering::Acquire)
            {
                if let Some(holder) = observer_holder.upgrade() {
                    if let Some(cancel) = holder.get() {
                        cancel.cancel(CancelCause::Deadline);
                    }
                }
            }
        });
        holder.set(cancel.clone()).unwrap();
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let mut budget = Budget::with_owners(
            MonitorPreparationLimits {
                value_occurrences: u64::MAX,
                storage: 64,
            },
            &cancel,
            bounds,
            storage.clone(),
        );
        let arena = retain_arena(&mut budget, 32);
        let retained_bytes = storage.live();
        retained.store(retained_bytes, Ordering::Release);
        armed.store(true, Ordering::Release);
        assert!(matches!(
            if native {
                budget.inspect(&native_key())
            } else {
                budget.inspect(&nested_checked_key())
            },
            Err(MonitorPreparationError::Cancelled(CancelCause::Deadline))
        ));
        assert_eq!(budget.value_occurrences(), u64::MAX);
        assert_eq!(budget.storage(), retained_bytes);
        assert_eq!(budget.scratch_storage(), 0, "walk scratch is released");
        assert_eq!(storage.live(), retained_bytes);
        let bytes = arena.capacity();
        drop(arena);
        budget.release_storage(bytes).unwrap(); // Cleanup must not poll cancellation.
        assert_eq!(budget.storage(), 0);
    }
}

#[test]
#[trace("FR-019-AC-2")]
fn denied_reservations_and_invalid_releases_preserve_live_counts() {
    let cancel = Cancel::new();
    let mut budget = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 10,
            storage: 32,
        },
        &cancel,
    );
    let arena = retain_arena(&mut budget, 32);
    assert!(matches!(
        budget.reserve_storage(1),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::Physical(_)
        ))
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
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 4096);
    let child = NodeKey::construct(
        "child".to_owned(),
        vec![PathSegment::Text("β".to_owned())],
        3,
        &bounds,
        &storage,
    )
    .unwrap();
    NodeKey::construct(
        "root".to_owned(),
        vec![PathSegment::Text("r".to_owned()), PathSegment::Node(child)],
        7,
        &bounds,
        &storage,
    )
    .unwrap()
}

#[ix_trace_rs::trace("FR-015-AC-15", "FR-019-AC-2")]
#[test]
fn native_key_inspection_checks_value_bound_and_releases_all_scratch() {
    let key = native_key();
    let cancel = Cancel::new();
    let mut exact = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 3,
            storage: 64,
        },
        &cancel,
    );
    exact.inspect(&key).unwrap();
    assert_eq!(exact.value_occurrences(), 3);
    assert_eq!(exact.storage(), 0);
    let mut one_under = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 0,
            storage: 64,
        },
        &cancel,
    );
    assert!(matches!(
        one_under.inspect(&key),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::ValueLimit { bound: 0, .. }
        ))
    ));
    assert_eq!(one_under.storage(), 0);
    let mut denied = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 39,
            storage: 0,
        },
        &cancel,
    );
    assert!(matches!(
        denied.inspect(&key),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::Physical(_)
        ))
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
        value_occurrences: u64::MAX,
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
    assert_eq!(
        slot_budget.value_occurrences(),
        index_budget.value_occurrences()
    );
    assert_eq!(slot_budget.storage(), 0);
    let mut limited = Budget::new(
        MonitorPreparationLimits {
            value_occurrences: 0,
            ..limits
        },
        &cancel,
    );
    assert!(matches!(
        limited.inspect(&node),
        Err(MonitorPreparationError::BoundedStop(
            filament_exact::Stop::ValueLimit { bound: 0, .. }
        ))
    ));
}
