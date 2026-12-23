// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_exact::{
    Bounds, Cancel, CancelCause, Integer, Stop, StorageBudget, StorageClass, Value,
};
use ix_trace_rs::trace;

use super::{stopped_input, value, PackageGraph};

#[test]
#[trace("FR-022-AC-15")]
fn provider_package_graph_borrows_the_request_owners() {
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 4096);
    let graph = PackageGraph::new(b"{}", &bounds, &storage);

    assert!(std::ptr::eq(graph.bounds, &bounds));
    assert!(std::ptr::eq(graph.storage, &storage));
}

#[test]
#[trace("FR-022-AC-15")]
fn provider_owner_stop_remains_a_typed_incomplete_terminal() {
    let stop = Stop::Cancelled {
        cause: CancelCause::Deadline,
    };

    let input = stopped_input(stop.clone());

    let fsl_analyze::provider::ProviderPluginInput::Terminal { value, .. } = input else {
        panic!("owner Stop must reach FSL as a typed terminal");
    };
    assert!(matches!(
        *value,
        fsl_replay::TerminalValue::Incomplete(fsl_replay::IncompleteCause::KernelStopped(actual))
            if actual == stop
    ));
}

#[test]
#[trace("FR-022-AC-15")]
fn exact_provider_integer_copy_uses_and_releases_request_storage() {
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Workspace, 4096);
    // 10^40 lies outside the inline i64 and i128 forms, so a copy allocates.
    // It is built under its own owner so `storage` counts only the copy.
    let source_storage = StorageBudget::new(StorageClass::Workspace, 4096);
    let large =
        || Integer::power_of_ten(40, &bounds, &source_storage).expect("the source is admitted");
    let source = fsl_replay_base::witness::WitnessValue::ExactInteger(large());

    let copied = value(&source, &bounds, &storage)
        .expect("the bounded copy is admitted")
        .expect("integer assignment is a value");
    assert!(matches!(&copied, Value::Integer(actual) if *actual == large()));
    assert!(
        storage.live() > 0,
        "the returned integer retains its owner lease"
    );

    drop(copied);
    assert_eq!(storage.live(), 0);
}
