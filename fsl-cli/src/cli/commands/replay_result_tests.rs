// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_semantic_value::catalog::Category;
use fsl_replay::OutcomeDocument;
use fsl_replay_base::outcome::label::Operation;
use ix_trace_rs::trace;

use super::{OutputFormat, replay_success_result};

#[test]
#[trace("FR-026-AC-1")]
fn replay_success_uses_exactly_one_result_shape() {
    let document = OutcomeDocument::new(Operation::Replay, None, Category::Success);
    let document_result = replay_success_result(
        Some(document),
        serde_json::json!({"format": "native-replay/1"}),
        Category::Success.exit_code(),
        OutputFormat::Json,
    );
    assert!(document_result.document.is_some());
    assert_eq!(document_result.category, Category::Success);

    let native_result = replay_success_result(
        None,
        serde_json::json!({"format": "native-replay/1"}),
        Category::Success.exit_code(),
        OutputFormat::Json,
    );
    assert!(native_result.document.is_none());
    assert_eq!(native_result.category, Category::Success);
}
