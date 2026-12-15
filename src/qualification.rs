// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-hosted complete FSL qualification assembly (FSL FR-567).

use std::borrow::Cow;
use std::path::Path;

use fsl_command::command::{CommandLimits, RunCause, RunError, RunLimits, RunResult};
use ix_trace_rs::implements;

/// Driver's production native-analysis operation for the qualification runner.
/// This does not replace the parity reference or select a test backend.
#[derive(Default)]
pub struct DriverAnalysis {
    negotiation: Option<crate::AnalyzeNegotiation>,
    providers: Vec<fsl_analyze::analyze::Engine>,
    options: fsl_analyze::provider::ProviderOptions,
}

impl DriverAnalysis {
    /// Retain the negotiation, started providers and options assembled by the caller.
    ///
    /// As for the public analysis operation, the negotiation must describe the
    /// registry containing these providers. The host neither starts processes
    /// nor reads a separate configuration. Engine clones retain their original
    /// shared transports for subsequent qualification calls.
    #[implements("FR-022-AC-14")]
    pub fn with_providers(
        negotiation: crate::AnalyzeNegotiation,
        providers: Vec<fsl_analyze::analyze::Engine>,
        options: fsl_analyze::provider::ProviderOptions,
    ) -> Self {
        Self {
            negotiation: Some(negotiation),
            providers,
            options,
        }
    }

    /// Run every qualification part through this configured production host.
    ///
    /// # Errors
    /// Returns the qualification library's original refusal or report error.
    #[implements("FR-022-AC-14", "FSL-FR-567-AC-9", "FSL-FR-567-AC-12")]
    pub fn qualify(
        &self,
        inputs: &fsl_qualification::qualify::QualifyInputs<'_>,
    ) -> fsl_qualification::error::Result<fsl_qualification::qualification::Execution> {
        fsl_qualification::qualify::execute_with_analysis(inputs, Some(self))
    }

    #[implements("FR-022-AC-14")]
    fn prepare(
        &self,
        operation: fsl_replay::Operation,
    ) -> Result<
        (
            Cow<'_, crate::AnalyzeNegotiation>,
            Vec<fsl_analyze::analyze::Engine>,
        ),
        Box<RunError>,
    > {
        let registration_fault = |_| {
            Box::new(RunError::new(
                operation,
                RunCause::AnalyzeFault,
                fsl_command::Sources::default(),
            ))
        };
        let negotiation = match &self.negotiation {
            Some(negotiation) => Cow::Borrowed(negotiation),
            None => Cow::Owned(crate::AnalyzeNegotiation::fsl().map_err(registration_fault)?),
        };
        let engines = crate::run_engines(self.providers.clone()).map_err(registration_fault)?;
        Ok((negotiation, engines))
    }
}

impl fsl_qualification::qualify::NativeAnalysis for DriverAnalysis {
    #[implements("FSpec-FR-336-AC-16", "FSpec-FR-336-AC-17")]
    fn classify_expected(
        &self,
        subject: &fsl_qualification::qualify::Subject,
        expected: &fsl_qualification::qualify::Expected,
    ) -> Option<bool> {
        crate::outcome::expected_is_wholly_unsupported(subject, expected)
    }

    #[implements(
        "FR-022-AC-14",
        "FSL-FR-567-AC-9",
        "FSL-FR-567-AC-11",
        "FSL-FR-567-AC-12"
    )]
    fn analyze(
        &self,
        path: &Path,
        limits: RunLimits,
        caller: &CommandLimits,
        cancel: &filament_exact::Cancel,
    ) -> Result<RunResult, Box<RunError>> {
        let (negotiation, engines) = self.prepare(fsl_replay::Operation::Analyze)?;
        crate::analyze(
            path,
            limits,
            caller,
            negotiation.as_ref(),
            engines,
            &self.options,
            cancel,
        )
    }

    #[implements("FR-022-AC-15")]
    fn settle_composition(
        &self,
        request: fsl_qualification::qualify::NativeCompositionRequest<'_>,
    ) -> Result<fsl_replay_planner::planner::PlannerResult, Box<RunError>> {
        let fsl_qualification::qualify::NativeCompositionRequest {
            path,
            limits,
            caller,
            cancel,
            request_index,
            settlement,
            read_limits,
            budget,
        } = request;
        let (negotiation, engines) = self.prepare(fsl_replay::Operation::Analyze)?;
        let fsl_qualification::qualify::NativeCompositionRequest {
            path,
            limits,
            caller,
            cancel,
            request_index,
            settlement,
            read_limits,
            budget,
        } = request;
        fsl_command::command::with_analyze_execution(
            path,
            limits,
            caller,
            negotiation.as_ref(),
            engines,
            &self.options,
            cancel,
            |operation| {
                operation.settle_composition(request_index, settlement, read_limits, budget)
            },
        )?
    }

    #[implements("FR-022-AC-14", "FSL-FR-567-AC-13")]
    fn run_specialized(
        &self,
        path: &Path,
        limits: RunLimits,
        overrides: &fsl_command::command::RequestOverrides<'_>,
        cancel: &filament_exact::Cancel,
    ) -> Result<RunResult, Box<RunError>> {
        let (negotiation, engines) = self.prepare(fsl_replay::Operation::Execute)?;
        let mut request = fsl_command::command::RunRequest::new(path, negotiation.as_ref());
        request.limits = limits;
        request.overrides = *overrides;
        request.providers = engines;
        request.options = self.options;
        request.cancel = Some(cancel);
        request.execution_cancel = Some(cancel);
        fsl_command::command::run(&request)
    }
}

/// Run the corpus, lifecycle matrix and parity parts together through Driver.
///
/// # Errors
/// Returns the qualification library's typed preflight refusal or report error.
#[implements("FSL-FR-567-AC-9", "FSL-FR-567-AC-11", "FSL-FR-567-AC-12")]
pub fn qualify(
    inputs: &fsl_qualification::qualify::QualifyInputs<'_>,
) -> fsl_qualification::error::Result<fsl_qualification::qualification::Execution> {
    DriverAnalysis::default().qualify(inputs)
}
