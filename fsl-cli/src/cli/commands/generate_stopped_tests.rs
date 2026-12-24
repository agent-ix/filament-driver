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

#[test]
#[trace("FR-002-AC-28")]
fn a_package_item_stop_record_is_rendered_as_an_incomplete_outcome_with_its_code() {
    use fsl_foundation::stop_record::StopRecord;

    let cases = [
        (
            StopRecord::search_limit("expansion.max_candidates", 4, 9),
            "stage_limit_exceeded",
        ),
        (
            StopRecord::interruption(CancelCause::Requested),
            "cancelled",
        ),
        (StopRecord::interruption(CancelCause::Deadline), "cancelled"),
    ];
    for (record, code) in cases {
        let result = super::generate_stopped_record(&record);
        assert_eq!(result.category, Category::Incomplete);
        assert!(result.diagnostic.is_none());
        let bytes = fsl_command::outcome_format::outcome_document_bytes(
            &result.document.expect("an outcome document"),
        )
        .expect("the document encodes");
        let document = String::from_utf8(bytes).expect("the document is text");
        assert!(document.contains(code), "{document}");
    }
}
