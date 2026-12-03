// SPDX-License-Identifier: AGPL-3.0-or-later
//! The selected Driver host's provider-aware specialized run operation.

use std::path::Path;

use fsl_command::command::{RequestOverrides, RunCause, RunError, RunLimits, RunResult};
use ix_trace_rs::implements;

#[implements("FSL-FR-567-AC-13")]
pub(super) fn execute(
    path: &Path,
    limits: RunLimits,
    overrides: &RequestOverrides<'_>,
    cancel: &filament_exact::Cancel,
) -> Result<RunResult, Box<RunError>> {
    let registration_fault = |_| {
        Box::new(RunError {
            cause: RunCause::AnalyzeFault,
            sources: fsl_command::Sources::default(),
        })
    };
    let negotiation = crate::AnalyzeNegotiation::fsl().map_err(registration_fault)?;
    let engines = crate::run_engines(Vec::new()).map_err(registration_fault)?;
    fsl_command::command::run_with_providers_and_limits_and_overrides(
        path,
        limits,
        overrides,
        &negotiation,
        engines,
        &fsl_analyze::provider::ProviderOptions::default(),
        cancel,
    )
}
