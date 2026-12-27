// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared native source fixtures for the driver and CLI integration tests.
#![allow(dead_code)] // each test target uses only some of these

use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass, ValueLimits};

/// The bounds, storage ledger, and cancellation signal shared by one test request.
pub struct RequestOwner {
    pub bounds: Bounds,
    pub storage: StorageBudget,
    pub cancel: Cancel,
}

impl RequestOwner {
    /// Build a request owner with generous defaults for tests that do not exercise limits.
    pub fn generous() -> Self {
        Self::new(
            fsl_foundation::setting::default_value_limits(),
            StorageClass::Workspace,
            1 << 20,
        )
    }

    /// Build one owner so its bounds and storage ledger share the same request cancellation.
    pub fn new(value_limits: ValueLimits, storage_class: StorageClass, storage_bytes: u64) -> Self {
        let cancel = Cancel::new();
        Self {
            bounds: Bounds::new(value_limits, cancel.clone()),
            storage: StorageBudget::new(storage_class, storage_bytes),
            cancel,
        }
    }
}

/// Build a source unit with FSL's pinned root profile and the supplied body.
pub fn unit(body: &str) -> String {
    format!(
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n{body}"
    )
}

/// Return the exact check-stage result-bound refusal fixture used by TC-006.
pub fn overflow_unit() -> String {
    unit("function unreachable_result using v(x: Int[0, 9]): Int[0, 10] pure { x + 100 }\n")
}
