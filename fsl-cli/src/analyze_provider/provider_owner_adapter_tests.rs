// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
use ix_trace_rs::trace;

use super::provider_route_exec;

#[test]
#[trace("FR-006-AC-16")]
fn provider_result_reader_adapter_reuses_request_bounds_and_storage_ledger() {
    let cancel = Cancel::new();
    let bounds = Bounds::new(fsl_foundation::setting::default_value_limits(), cancel);
    let storage = StorageBudget::new(StorageClass::Workspace, 128);

    let exec = provider_route_exec(&bounds, &storage);

    assert!(std::ptr::eq(exec.bounds(), &bounds));
    let lease = exec
        .storage()
        .budget()
        .reserve(17)
        .expect("the request storage admits the lease");
    assert_eq!(storage.live(), 17);
    drop(lease);
    assert_eq!(storage.live(), 0);
}
