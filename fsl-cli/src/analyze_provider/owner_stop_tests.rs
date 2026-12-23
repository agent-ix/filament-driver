// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_exact::{Bounds, Cancel, CancelCause, Stop, StorageBudget, StorageClass};
use ix_trace_rs::trace;

use super::{stopped_input, PackageGraph};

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
