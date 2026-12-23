// SPDX-License-Identifier: AGPL-3.0-or-later

use super::IntakeError;
use filament_exact::{CancelCause, Stop};
use ix_trace_rs::trace;

#[test]
#[trace("FR-026-AC-6")]
fn bounded_stop_error_formats_without_erasing_the_typed_stop() {
    let stop = Stop::Cancelled {
        cause: CancelCause::Requested,
    };
    let error = IntakeError::BoundedStop(stop.clone());

    assert!(error
        .to_string()
        .starts_with("bounded frame graph projection stopped:"));
    assert!(matches!(error, IntakeError::BoundedStop(actual) if actual == stop));
}

#[test]
#[trace("FR-026-AC-6")]
fn bounded_graph_stop_conversion_preserves_the_original_stop() {
    let stop = Stop::Cancelled {
        cause: CancelCause::Deadline,
    };
    let error = IntakeError::from(fsl_package_base::wire_id::BoundedWireGraphError::Stop(
        stop.clone(),
    ));

    assert!(matches!(error, IntakeError::BoundedStop(actual) if actual == stop));
}
