// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned outcomes for accepted commands this build does not route.

use filament_semantic_value::catalog::Category;
use fsl_replay::OutcomeDocument;
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
use fsl_replay_base::outcome::label::Operation;
use ix_trace_rs::implements;

/// The operation-owner code for an accepted but unrouted command.
pub const UNROUTED_OPERATION_CODE: &str = "unsupported_operation";
/// The operation-owner cause for an accepted but unrouted command.
pub const UNROUTED_OPERATION_CAUSE: &str = "operation-not-routed";
/// The category of the accepted but unrouted command outcome.
pub const UNROUTED_OPERATION_CATEGORY: Category = Category::Unsupported;

/// Classify a whole expected outcome through its operation owner's catalog.
/// Native values are admitted only for the unambiguous runtime/analyze carrier;
/// other value subjects remain unclassified rather than promoting user JSON.
/// An affirmative classification is not an oracle match or positive coverage.
#[implements("FSpec-FR-336-AC-16", "FSpec-FR-336-AC-17")]
pub fn expected_is_wholly_unsupported(
    subject: &fsl_qualification::qualify::Subject,
    expected: &fsl_qualification::qualify::Expected,
) -> Option<bool> {
    use fsl_qualification::qualify::{ConsumerType, Expected, Operation as CorpusOperation};

    match expected {
        Expected::Value { value } => {
            if subject.consumer_type() != ConsumerType::Runtime
                || subject.operation() != &CorpusOperation::Analyze
            {
                return None;
            }
            let (document, root, items) = fsl_qualification::qualify::assess_native_outcome(value);
            let document = document.ok()?.ok()?;
            if document.operation() != Operation::Analyze {
                return None;
            }
            let mut whole = root? == Category::Unsupported;
            for category in items {
                whole &= category? == Category::Unsupported;
            }
            Some(whole)
        }
        Expected::Refusal {
            code,
            cause,
            details,
        } => {
            if code == UNROUTED_OPERATION_CODE {
                if cause != UNROUTED_OPERATION_CAUSE
                    || subject.consumer_type() != ConsumerType::Tool
                    || details.get("detail")?.get("verb")?.as_str()? != subject.operation().as_str()
                    || details.get("locus")?.get("kind")?.as_str()? != "invocation"
                {
                    return None;
                }
                // The existing operation vocabulary establishes identity; current
                // routing cannot invalidate a historical unsupported expectation.
                let _: Operation = serde_json::from_value(serde_json::Value::String(
                    subject.operation().as_str().to_owned(),
                ))
                .ok()?;
                Some(UNROUTED_OPERATION_CATEGORY == Category::Unsupported)
            } else {
                fsl_foundation::diagnostic::Code::from_code(code)
                    .map(fsl_foundation::diagnostic::Code::is_unsupported)
            }
        }
    }
}

/// Construct the outcome of an accepted but unrouted command.
/// The caller's routing guard decides whether to emit it; construction does
/// not consult current routing or invalidate historical expected outcomes.
#[implements("FSpec-FR-522-AC-1")]
pub fn unrouted_outcome(operation: Operation, verb: &str) -> OutcomeDocument {
    let line = format!(
        "fsl {verb}: this build does not route the {verb} operation ({UNROUTED_OPERATION_CODE})"
    );
    OutcomeDocument::new(operation, None, UNROUTED_OPERATION_CATEGORY).with_diagnostics(vec![
        OutcomeDiagnostic::new(
            Some(UNROUTED_OPERATION_CAUSE),
            UNROUTED_OPERATION_CODE,
            None,
            line,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::expected_is_wholly_unsupported;
    use filament_semantic_value::catalog::Category;
    use fsl_foundation::{BackendId, RequestIndex};
    use fsl_qualification::qualify::{Expected, Subject};
    use fsl_replay::{OutcomeDocument, OutcomeItem};
    use fsl_replay_base::outcome::label::Operation;
    use fsl_replay_base::proof_result::UnavailabilityCause;
    use fsl_replay_settle::TerminalRecord;
    use ix_trace_rs::trace;
    use serde_json::{json, Value};

    fn subject(consumer: &str, operation: &str) -> Subject {
        serde_json::from_value(json!({"consumer_type": consumer, "operation": operation})).unwrap()
    }

    fn value_expected(value: Value) -> Expected {
        serde_json::from_value(json!({"disposition": "value", "value": value})).unwrap()
    }

    fn native_value(mixed: bool) -> Value {
        let mut unsupported = TerminalRecord::unsupported(
            RequestIndex::new(0),
            BackendId::new("fsl-en-5"),
            UnavailabilityCause::SolverAbsent,
        );
        let mut items = vec![OutcomeItem::from_terminal(&mut unsupported)];
        if mixed {
            let mut tested =
                TerminalRecord::tested(RequestIndex::new(1), BackendId::new("fsl-en-5"));
            items.push(OutcomeItem::from_terminal(&mut tested));
        }
        let bytes = fsl_command::outcome_format::outcome_document_bytes(
            &OutcomeDocument::new(Operation::Analyze, None, Category::Unsupported)
                .with_empty_analyze_members()
                .with_items(items),
        )
        .unwrap();
        fsl_replay::read_outcome_document(&bytes).expect("public native fixture is admitted");
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    #[trace("FSpec-FR-336-AC-17")]
    fn native_classifier_requires_every_item_to_be_unsupported() {
        let subject = subject("runtime", "analyze");
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(native_value(false))),
            Some(true)
        );
        let mut mixed = native_value(true);
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(mixed.clone())),
            Some(false)
        );
        mixed["items"].as_array_mut().unwrap().reverse();
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(mixed.clone())),
            Some(false)
        );
        mixed["category"] = json!("success");
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(mixed)),
            Some(false)
        );
    }

    #[test]
    #[trace("FSpec-FR-336-AC-17")]
    fn native_classifier_fails_closed_for_unknown_or_unreadable_values() {
        let subject = subject("runtime", "analyze");
        for pointer in ["/category", "/items/0/category"] {
            let mut value = native_value(false);
            *value.pointer_mut(pointer).unwrap() = json!("unknown-category");
            assert_eq!(
                expected_is_wholly_unsupported(&subject, &value_expected(value)),
                None
            );
        }
        let mut malformed = native_value(false);
        malformed["format"] = json!("not-an-outcome");
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(malformed)),
            None
        );
        let mut unencodable = native_value(false);
        unencodable["unsafe"] = json!(9_007_199_254_740_992_u64);
        assert_eq!(
            expected_is_wholly_unsupported(&subject, &value_expected(unencodable)),
            None
        );
    }

    #[test]
    #[trace("FSpec-FR-336-AC-16", "FSpec-FR-336-AC-17")]
    fn native_classifier_requires_an_unambiguous_analyze_carrier() {
        let expected = value_expected(native_value(false));
        for subject in [subject("tool", "analyze"), subject("runtime", "run")] {
            assert_eq!(expected_is_wholly_unsupported(&subject, &expected), None);
        }
        let value: Value = serde_json::from_slice(
            &fsl_command::outcome_format::outcome_document_bytes(&super::unrouted_outcome(
                Operation::Generate,
                "generate",
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            expected_is_wholly_unsupported(&subject("runtime", "analyze"), &value_expected(value)),
            None
        );
    }

    #[test]
    #[trace("FSpec-FR-336-AC-16")]
    fn command_classifier_checks_original_command_identity() {
        let original = json!({"disposition":"refusal", "code":"unsupported_operation", "cause":"operation-not-routed", "details":{"detail":{"verb":"analyze"}, "locus":{"kind":"invocation"}}});
        let tool = subject("tool", "analyze");
        let expected: Expected = serde_json::from_value(original.clone()).unwrap();
        assert_eq!(
            expected_is_wholly_unsupported(&tool, &expected),
            Some(true),
            "current routing does not invalidate a historical refusal"
        );
        assert_eq!(
            expected_is_wholly_unsupported(&subject("runtime", "analyze"), &expected),
            None
        );
        for (pointer, replacement) in [
            ("/cause", "wrong-cause"),
            ("/details/detail/verb", "generate"),
            ("/details/locus/kind", "source"),
        ] {
            let mut changed = original.clone();
            *changed.pointer_mut(pointer).unwrap() = json!(replacement);
            assert_eq!(
                expected_is_wholly_unsupported(&tool, &serde_json::from_value(changed).unwrap()),
                None
            );
        }
        let mut missing = original;
        missing["details"] = json!({});
        assert_eq!(
            expected_is_wholly_unsupported(&tool, &serde_json::from_value(missing).unwrap()),
            None
        );
        let unknown: Expected = serde_json::from_value(json!({"disposition":"refusal", "code":"unsupported_operation", "cause":"operation-not-routed", "details":{"detail":{"verb":"unknown"}, "locus":{"kind":"invocation"}}})).unwrap();
        assert_eq!(
            expected_is_wholly_unsupported(&subject("tool", "unknown"), &unknown),
            None
        );
    }

    #[test]
    #[trace("FSpec-FR-336-AC-16")]
    fn refusal_classifier_uses_the_owner_catalog_and_rejects_unknown_codes() {
        for (code, classification) in [
            ("unsupported_construct", Some(true)),
            ("invalid-request", Some(false)),
            ("unknown-code", None),
        ] {
            let expected: Expected = serde_json::from_value(json!({"disposition":"refusal", "code":code, "cause":"authored-cause", "details":{}})).unwrap();
            assert_eq!(
                expected_is_wholly_unsupported(&subject("tool", "analyze"), &expected),
                classification,
                "{code}"
            );
        }
    }
}
