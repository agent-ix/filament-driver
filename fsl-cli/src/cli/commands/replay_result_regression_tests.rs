// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_semantic_value::catalog::Category;
use fsl_replay::OutcomeDocument;
use fsl_replay_base::outcome::label::Operation;
use ix_trace_rs::trace;

use super::{replay_success_result, OutputFormat};

#[test]
#[trace("FR-026-AC-1", "FR-026-AC-2")]
fn replay_success_keeps_document_and_native_result_arms_distinct() {
    let expected_native = serde_json::json!({
        "format": "native-replay/1",
        "result": {
            "kind": "replayed",
            "results": [{"arm": "input", "settlement": "reproduced-without-witness"}]
        }
    });

    let document = OutcomeDocument::new(Operation::Replay, None, Category::Success);
    let outcome = replay_success_result(
        Some(document),
        expected_native.clone(),
        Category::Success.exit_code(),
        OutputFormat::Json,
    );
    assert_eq!(outcome.category, Category::Success);
    assert!(outcome.document.is_some());
    assert!(outcome.analyze_document.is_none());

    let native = replay_success_result(
        None,
        expected_native.clone(),
        Category::Success.exit_code(),
        OutputFormat::Json,
    );
    assert_eq!(native.category, Category::Success);
    assert!(native.document.is_none());
    assert_eq!(native.analyze_document.as_ref(), Some(&expected_native));
}

#[test]
#[trace("FR-026-AC-2")]
fn native_replay_text_keeps_the_replay_result_shape() {
    let native = serde_json::json!({
        "format": "native-replay/1",
        "result": {
            "kind": "replayed",
            "results": [{"arm": "input", "settlement": "reproduced-without-witness"}]
        }
    });
    let result = replay_success_result(
        None,
        native,
        Category::Success.exit_code(),
        OutputFormat::Text,
    );
    assert_eq!(
        result.text_output.as_deref(),
        Some("replay: success (exit 0)\nresult 0: input reproduced-without-witness\n")
    );
}
