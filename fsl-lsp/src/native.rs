// SPDX-License-Identifier: AGPL-3.0-or-later
//! Projection of native FSL check and canonical formatting answers.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;

use fsl_command::command::{self, CheckExtensionInput, CheckInputs, CheckOutcome};
use fsl_cst::format::{format_with_limits_and_cancel, FormatLimits};
use fsl_cst::{ParserContext, SyntaxLimits};
use fsl_foundation::source::provenance::RawSourceRef;
use fsl_foundation::{Source, SourceIdentity};
use fsl_replay::{OutcomeDiagnostic, OutcomeLocus};
use ix_trace_rs::implements;
use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, NumberOrString,
    TextEdit, Uri,
};

use crate::document::{Configured, Snapshot};
use crate::position::{Encoding, Positions};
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
    Answer::Diagnostics(project_diagnostics(work, &result))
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

fn project_diagnostics(work: &Work, result: &CheckOutcome) -> Vec<Diagnostic> {
    let mut locations = Locations {
        snapshot: &work.snapshot,
        encoding: work.encoding,
        sources: result.sources().as_slice(),
        indexed: HashMap::new(),
    };
    result
        .document()
        .diagnostics()
        .iter()
        .map(|diagnostic| locations.diagnostic(diagnostic, work.related_diagnostics))
        .collect()
}

struct Locations<'a> {
    snapshot: &'a Snapshot,
    encoding: Encoding,
    sources: &'a [Source],
    indexed: HashMap<&'a RawSourceRef, (Uri, Positions<'a>)>,
}

impl Locations<'_> {
    #[implements("FR-032-AC-3", "FR-032-AC-6")]
    fn diagnostic(&mut self, diagnostic: &OutcomeDiagnostic, related: bool) -> Diagnostic {
        let location = diagnostic.locus().and_then(|locus| self.locate(locus));
        let mut result = Diagnostic {
            severity: Some(DiagnosticSeverity::ERROR),
            code: Some(NumberOrString::String(diagnostic.code().into())),
            source: Some("fsl".into()),
            message: diagnostic.message().into(),
            ..Diagnostic::default()
        };
        if let Some(location) = &location {
            if location.uri == self.snapshot.stamp.uri {
                result.range = location.range;
                return result;
            }
        }
        result.data = diagnostic
            .locus()
            .and_then(|locus| serde_json::to_value(locus).ok());
        if related {
            result.related_information = location.map(|location| {
                vec![DiagnosticRelatedInformation {
                    location,
                    message: diagnostic.message().into(),
                }]
            });
        }
        result
    }

    fn locate(&mut self, locus: &OutcomeLocus) -> Option<Location> {
        let (source, start, end) = match locus {
            OutcomeLocus::Region { source, start, end } => (
                self.sources
                    .iter()
                    .find(|item| item.reference() == source)?,
                usize::try_from(*start).ok()?,
                usize::try_from(*end).ok()?,
            ),
            OutcomeLocus::Located { file, span } => (
                self.sources.iter().find(|item| item.path() == file)?,
                span.start.byte,
                span.end.byte,
            ),
            _ => return None,
        };
        let (uri, positions) = match self.indexed.entry(source.reference()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert((
                checked_uri(self.snapshot, source)?,
                Positions::new(source.text(), self.encoding),
            )),
        };
        Some(Location::new(
            uri.clone(),
            positions.range(start, end).ok()?,
        ))
    }
}

pub(crate) fn checked_uri(snapshot: &Snapshot, source: &Source) -> Option<Uri> {
    let path = Path::new(source.path());
    if path == snapshot.stamp.path {
        return (source.text() == snapshot.text.as_ref()).then(|| snapshot.stamp.uri.clone());
    }
    let input = snapshot.inputs.get(path)?;
    if input
        .overlay
        .as_ref()
        .is_some_and(|(_, text)| source.text() != text.as_ref())
    {
        return None;
    }
    Some(input.file.uri.clone())
}
