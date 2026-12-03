// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-hosted complete FSL qualification assembly (FSL FR-567).

use std::path::Path;

use fsl_command::command::{CommandLimits, RunCause, RunError, RunLimits, RunResult};

/// Driver's production native-analysis operation for the qualification runner.
/// This does not replace the parity reference or select a test backend.
pub struct DriverAnalysis;

impl xtask::qualify::NativeAnalysis for DriverAnalysis {
    fn classify_expected(
        &self,
        subject: &xtask::qualify::Subject,
        expected: &xtask::qualify::Expected,
    ) -> Option<bool> {
        crate::outcome::expected_is_wholly_unsupported(subject, expected)
    }

    fn analyze(
        &self,
        path: &Path,
        limits: RunLimits,
        caller: &CommandLimits,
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
        crate::analyze(
            path,
            limits,
            caller,
            &negotiation,
            engines,
            &fsl_analyze::provider::ProviderOptions::default(),
            cancel,
        )
    }
}

/// Run the corpus, lifecycle matrix and parity parts together through Driver.
///
/// # Errors
/// Returns the qualification library's typed preflight refusal or report error.
pub fn qualify(
    inputs: &xtask::qualify::QualifyInputs<'_>,
) -> xtask::error::Result<xtask::qualification::Execution> {
    xtask::qualify::execute_with_analysis(inputs, Some(&DriverAnalysis))
}
