// SPDX-License-Identifier: AGPL-3.0-or-later
//! Caller-count bound and retained-storage reservations for monitor preparation.

use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass, StorageLease, ValueLimits};
use ix_trace_rs::implements;

use super::{
    material::Material, AdmittedMonitorSelection, MonitorPreparationError, MonitorPreparationLimits,
};

pub(super) type LeaseOwner = Rc<RefCell<Vec<StorageLease>>>;

#[cfg(test)]
mod tests;

pub(super) struct Budget<'a> {
    cancel: &'a Cancel,
    limits: MonitorPreparationLimits,
    bounds: Bounds,
    native_storage: StorageBudget,
    leases: LeaseOwner,
}

impl<'a> Budget<'a> {
    #[implements("FR-019-AC-2")]
    pub(super) fn new(limits: MonitorPreparationLimits, cancel: &'a Cancel) -> Self {
        let mut value_limits = ValueLimits::default();
        value_limits.value_occurrences = limits.value_occurrences;
        Self::with_owners(
            limits,
            cancel,
            Bounds::new(value_limits, cancel.clone()),
            StorageBudget::new(StorageClass::Workspace, limits.storage),
        )
    }

    /// Resume one phase with the request's original shared owners.
    #[implements("FR-019-AC-2")]
    pub(super) fn with_owners(
        limits: MonitorPreparationLimits,
        cancel: &'a Cancel,
        bounds: Bounds,
        native_storage: StorageBudget,
    ) -> Self {
        Self::with_lease_owner(
            limits,
            cancel,
            bounds,
            native_storage,
            Rc::new(RefCell::new(Vec::new())),
        )
    }

    #[implements("FR-019-AC-2")]
    pub(super) fn with_lease_owner(
        limits: MonitorPreparationLimits,
        cancel: &'a Cancel,
        bounds: Bounds,
        native_storage: StorageBudget,
        leases: LeaseOwner,
    ) -> Self {
        Self {
            cancel,
            limits,
            bounds,
            native_storage,
            leases,
        }
    }

    /// Resume with the exact same value and storage owners retained by admission.
    #[implements("FR-019-AC-2")]
    pub(super) fn resume(
        selection: &AdmittedMonitorSelection<'_>,
        cancel: &'a Cancel,
    ) -> Result<Self, MonitorPreparationError> {
        Ok(Self {
            cancel,
            limits: selection.request().limits,
            bounds: selection.bounds.clone(),
            native_storage: selection.storage.clone(),
            leases: selection.lease_owner(),
        })
    }

    pub(super) fn bounds(&self) -> &Bounds {
        &self.bounds
    }

    pub(super) fn native_storage(&self) -> &StorageBudget {
        &self.native_storage
    }

    pub(super) fn visit(&mut self, next: u64) -> Result<(), MonitorPreparationError> {
        self.cancel.poll();
        if let Some(cause) = self.cancel.cause() {
            return Err(MonitorPreparationError::Cancelled(cause));
        }
        self.bounds
            .check(filament_exact::LimitKind::ValueOccurrences, next)
            .map_err(MonitorPreparationError::BoundedStop)
    }

    pub(super) fn inspect<T: Material + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), MonitorPreparationError> {
        self.visit(1)?;
        value.inspect_material(self)
    }

    #[implements("FR-019-AC-2")]
    pub(super) fn push_key<T>(
        &mut self,
        pending: &mut Vec<T>,
        node: T,
    ) -> Result<(), MonitorPreparationError> {
        self.visit(1)?;
        if pending.len() == pending.capacity() {
            let before = pending.capacity();
            let slot = size_of::<T>();
            self.reserve_storage(slot)?;
            if let Err(cause) = pending.try_reserve_exact(1) {
                self.release_storage(slot)?;
                return Err(MonitorPreparationError::Allocation(cause));
            }
            // An allocator may grant more than the exact request. Never keep
            // a worklist whose reported capacity exceeds the caller limit.
            let extra_slots = pending.capacity() - before - 1;
            if extra_slots != 0 {
                let extra =
                    extra_slots
                        .checked_mul(slot)
                        .ok_or(MonitorPreparationError::Storage {
                            limit: self.limits.storage,
                            consumed: self.storage(),
                            next: u64::MAX,
                        })?;
                self.reserve_storage(extra)?;
            }
        }
        pending.push(node);
        Ok(())
    }

    pub(super) fn remaining(&self) -> u64 {
        self.limits.value_occurrences
    }
    pub(super) fn value_occurrences(&self) -> u64 {
        self.limits.value_occurrences
    }

    /// Reserve additional live allocation capacity before allocating.
    #[implements("FR-019-AC-2")]
    pub(super) fn reserve_storage(&mut self, bytes: usize) -> Result<(), MonitorPreparationError> {
        self.visit(0)?;
        let next = u64::try_from(bytes).unwrap_or(u64::MAX);
        let lease = self
            .native_storage
            .reserve(next)
            .map_err(MonitorPreparationError::BoundedStop)?;
        self.leases.borrow_mut().push(lease);
        Ok(())
    }

    /// Charge an owned vector's requested capacity before its allocation.
    ///
    /// This is for one-shot retained vectors whose exact cardinality is known
    /// from an already admitted row. Incremental vectors should use
    /// `push_key`, which charges each growth before reserving it.
    #[implements("FR-019-AC-2")]
    pub(super) fn reserve_capacity<T>(
        &mut self,
        capacity: usize,
    ) -> Result<(), MonitorPreparationError> {
        let bytes = capacity
            .checked_mul(size_of::<T>())
            .ok_or(MonitorPreparationError::Storage {
                limit: self.limits.storage,
                consumed: self.storage(),
                next: u64::MAX,
            })?;
        self.reserve_storage(bytes)
    }

    /// Release actual freed capacity. Cleanup never polls cancellation.
    #[implements("FR-019-AC-2")]
    pub(super) fn release_storage(&mut self, bytes: usize) -> Result<(), MonitorPreparationError> {
        let released = u64::try_from(bytes).unwrap_or(u64::MAX);
        let reserved = self.storage();
        if released > reserved {
            return Err(MonitorPreparationError::StorageAccounting { reserved, released });
        }
        let mut remaining = released;
        while remaining > 0 {
            let Some(mut lease) = self.leases.borrow_mut().pop() else {
                return Err(MonitorPreparationError::StorageAccounting { reserved, released });
            };
            let bytes = lease.bytes();
            if bytes <= remaining {
                remaining -= bytes;
            } else {
                lease
                    .resize(bytes - remaining)
                    .map_err(MonitorPreparationError::BoundedStop)?;
                remaining = 0;
                self.leases.borrow_mut().push(lease);
            }
        }
        Ok(())
    }

    /// Remaining live storage allowance shared by scratch and retained arenas.
    pub(super) fn remaining_storage(&self) -> u64 {
        self.native_storage.bound() - self.native_storage.live()
    }
    /// Actual current live logical allocation reservations.
    pub(super) fn storage(&self) -> u64 {
        self.native_storage.live()
    }

    #[implements("FR-019-AC-2")]
    pub(super) fn lease_owner(&self) -> LeaseOwner {
        Rc::clone(&self.leases)
    }

    /// Release this walk's scratch after its vector has actually been dropped.
    pub(super) fn release_scratch(&mut self, before: u64) -> Result<(), MonitorPreparationError> {
        let reserved = self.storage();
        let Some(released) = reserved.checked_sub(before) else {
            return Err(MonitorPreparationError::StorageAccounting {
                reserved,
                released: before,
            });
        };
        let bytes = usize::try_from(released)
            .map_err(|_| MonitorPreparationError::StorageAccounting { reserved, released })?;
        self.release_storage(bytes)
    }
}
