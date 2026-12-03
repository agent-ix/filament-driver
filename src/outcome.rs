// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned outcomes for accepted commands this build does not route.

use filament_semantic_value::catalog::Category;
use fsl_replay::{Operation, OutcomeDiagnostic, OutcomeDocument};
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
    subject: &xtask::qualify::Subject,
    expected: &xtask::qualify::Expected,
) -> Option<bool> {
    use xtask::qualify::{ConsumerType, Expected, Operation as CorpusOperation};

    match expected {
        Expected::Value { value } => {
            if subject.consumer_type() != ConsumerType::Runtime
                || subject.operation() != &CorpusOperation::Analyze
            {
                return None;
            }
            let (document, root, items) = xtask::qualify::assess_native_outcome(value);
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
