// SPDX-License-Identifier: AGPL-3.0-or-later
//! Projection of native FSL check and canonical formatting answers.

use fsl_command::command::{self, CheckExtensionInput, CheckInputs};
use fsl_cst::format::{format_with_limits_and_cancel, FormatLimits};
use fsl_cst::{ParserContext, SyntaxLimits};
use fsl_foundation::SourceIdentity;
use ix_trace_rs::implements;
use lsp_types::TextEdit;

use crate::diagnostic::project;
use crate::document::Configured;
use crate::position::Positions;
use crate::server::{Answer, Work};
use crate::wire::{ErrorCode, RpcError};

pub(crate) fn check_inputs(config: &Configured) -> CheckInputs {
    CheckInputs {
        models: config
            .models
            .iter()
            .map(|(identity, file)| (identity.clone(), file.path.clone()))
            .collect(),
        libraries: config
            .libraries
            .iter()
            .map(|(identity, file)| (identity.clone(), file.path.clone()))
            .collect(),
        extensions: config
            .extensions
            .iter()
            .map(|entry| CheckExtensionInput {
                authority: entry.authority.clone(),
                identity: entry.identity.clone(),
                file: entry.file.path.clone(),
                depends_on: entry.depends_on.clone(),
                capabilities: entry.capabilities.clone(),
            })
            .collect(),
        integer_division: config.integer_division,
        ..CheckInputs::default()
    }
}

#[implements("FR-032-AC-3", "FR-032-AC-7")]
pub(crate) fn diagnostics(work: &Work) -> Answer {
    let snapshot = &work.snapshot;
    let result = command::check_outcome_with_source(
        &snapshot.stamp.path,
        &check_inputs(&snapshot.config),
        Some(snapshot.text.as_bytes()),
        &snapshot.overlays(),
        &work.cancel,
    );
    Answer::Diagnostics(project(
        snapshot,
        work.encoding,
        work.related_diagnostics,
        &result,
    ))
}

#[implements("FR-032-AC-4", "FR-032-AC-7")]
pub(crate) fn format(work: &Work, parser: &ParserContext) -> Result<Answer, RpcError> {
    let snapshot = &work.snapshot;
    let path = snapshot.stamp.path.to_string_lossy();
    let parsed = fsl_cst::parse_with_cancel(
        parser,
        SourceIdentity::new("filament", path.as_ref()),
        path.as_ref(),
        snapshot.text.as_bytes(),
        SyntaxLimits::default(),
        &work.cancel,
    )
    .map_err(|failure| RpcError::new(ErrorCode::RequestFailed, failure.to_string()))?;
    let formatted =
        format_with_limits_and_cancel(&parsed, FormatLimits::default(), &work.cancel)
            .map_err(|failure| RpcError::new(ErrorCode::RequestFailed, failure.to_string()))?;
    let edits = if formatted == snapshot.text.as_ref() {
        Vec::new()
    } else {
        let range = Positions::new(&snapshot.text, work.encoding)
            .range(0, snapshot.text.len())
            .map_err(|error| RpcError::new(ErrorCode::RequestFailed, error.to_string()))?;
        vec![TextEdit::new(range, formatted)]
    };
    Ok(Answer::Format(edits))
}
