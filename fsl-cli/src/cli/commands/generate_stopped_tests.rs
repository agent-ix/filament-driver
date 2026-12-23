// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_exact::{CancelCause, Stop};
use filament_semantic_value::catalog::Category;
use ix_trace_rs::trace;

use super::generate_stopped;

#[test]
#[trace("FR-002-AC-28")]
fn generation_stop_is_rendered_as_an_incomplete_outcome() {
    let result = generate_stopped(Stop::Cancelled {
        cause: CancelCause::Requested,
    });

    assert_eq!(result.category, Category::Incomplete);
    assert!(result.document.is_some());
    assert!(result.diagnostic.is_none());
}
