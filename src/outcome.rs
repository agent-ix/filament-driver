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
