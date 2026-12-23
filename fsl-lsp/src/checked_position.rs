// SPDX-License-Identifier: AGPL-3.0-or-later
//! LSP positions projected from the revision-bound checked FSL authoring API.

use std::sync::Arc;

use filament_exact::Stop;
use filament_spec_language::complete::{
    complete_document, navigate_document, AuthoringDocument, CheckedSourceSpan, CompleteParser,
    DocumentFailure, NavigationAnswer, PositionResult,
};
use fsl_command::command::prepare_check_position;
use fsl_foundation::diagnostic::StageFailure;
use fsl_foundation::source::provenance::RawSourceRef;
use fsl_replay::spine::{CompileRefusal, FrontEndFailure};
use fsl_replay::OutcomeDiagnostic;
use fsl_semantics_check::check::PositionProfile;
use ix_trace_rs::implements;
use lsp_types::{CompletionItem, CompletionTextEdit, Location, Position, TextEdit};

use crate::diagnostic::checked_uri;
use crate::native::check_inputs;
use crate::position::Positions;
use crate::server::{Answer, Work};
use crate::wire::{ErrorCode, RpcError};

pub(crate) enum Query {
    Definition,
    References { include_declaration: bool },
    Completion,
}

#[implements("FR-032-AC-5", "FR-032-AC-6", "FR-032-AC-7")]
pub(crate) fn checked_position(
    work: &Work,
    parser: &Arc<CompleteParser>,
    cursor: Position,
    query: Query,
) -> Result<Answer, RpcError> {
    let snapshot = &work.snapshot;
    let positions = Positions::new(&snapshot.text, work.encoding);
    let byte = positions
        .offset(cursor)
        .map_err(|error| RpcError::new(ErrorCode::InvalidParams, error.to_string()))?;
    let prepared = Arc::new(
        prepare_check_position(
            &snapshot.stamp.path,
            &check_inputs(&snapshot.config),
            snapshot.text.as_bytes(),
            &snapshot.overlays(),
            &work.cancel,
        )
        .map_err(|failure| diagnostic_error(failure.document().diagnostics()))?,
    );
    let root_reference = prepared.source().reference().clone();
    let owner = AuthoringDocument::open_prepared(Arc::clone(parser), Arc::clone(&prepared));
    let request = owner.position_request(prepared, byte);

    match query {
        Query::Definition => {
            let answer = current(owner.receive_position(navigate_document(&request)))?;
            let location = match answer {
                NavigationAnswer::Bound { definition, .. } => Some(checked_location(
                    work,
                    &positions,
                    &root_reference,
                    &definition,
                )?),
                NavigationAnswer::Unbound => None,
            };
            Ok(Answer::Definition(location))
        }
        Query::References {
            include_declaration,
        } => {
            let answer = current(owner.receive_position(navigate_document(&request)))?;
            let locations = match answer {
                NavigationAnswer::Bound {
                    definition,
                    references,
                    ..
                } => {
                    let mut locations = references
                        .iter()
                        .map(|span| checked_location(work, &positions, &root_reference, span))
                        .collect::<Result<Vec<_>, _>>()?;
                    if include_declaration {
                        locations.push(checked_location(
                            work,
                            &positions,
                            &root_reference,
                            &definition,
                        )?);
                    }
                    locations
                }
                NavigationAnswer::Unbound => Vec::new(),
            };
            Ok(Answer::References(locations))
        }
        Query::Completion => {
            let answer = current(owner.receive_position(complete_document(&request)))?;
            let cursor = positions
                .position(byte)
                .map_err(|error| RpcError::new(ErrorCode::InvalidParams, error.to_string()))?;
            let replacement = positions
                .range(answer.replacement.start, answer.replacement.end)
                .map_err(|error| RpcError::new(ErrorCode::RequestFailed, error.to_string()))?;
            if replacement.start.line != replacement.end.line
                || cursor < replacement.start
                || cursor > replacement.end
            {
                return Err(RpcError::new(
                    ErrorCode::RequestFailed,
                    "FSL replacement cannot be represented as a completion edit at this position",
                ));
            }
            let items = answer
                .candidates
                .into_iter()
                .map(|candidate| {
                    check_cancel(work)?;
                    Ok(CompletionItem {
                        label: candidate.spelling.clone(),
                        filter_text: Some(candidate.spelling.clone()),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
                            replacement,
                            candidate.spelling,
                        ))),
                        ..CompletionItem::default()
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Answer::Completion(items))
        }
    }
}

fn checked_location(
    work: &Work,
    positions: &Positions<'_>,
    root_reference: &RawSourceRef,
    checked: &CheckedSourceSpan,
) -> Result<Location, RpcError> {
    check_cancel(work)?;
    let span = checked.span;
    let (uri, range) = if checked.source.reference() == root_reference {
        (
            work.snapshot.stamp.uri.clone(),
            positions.range(span.start, span.end),
        )
    } else {
        let uri = checked_uri(&work.snapshot, &checked.source).ok_or_else(|| {
            RpcError::new(
                ErrorCode::RequestFailed,
                "FSL location has no matching document URI",
            )
        })?;
        (
            uri,
            Positions::new(checked.source.text(), work.encoding).range(span.start, span.end),
        )
    };
    Ok(Location::new(
        uri,
        range.map_err(|error| RpcError::new(ErrorCode::RequestFailed, error.to_string()))?,
    ))
}

fn check_cancel(work: &Work) -> Result<(), RpcError> {
    if work.cancel.cause().is_some() {
        return Err(RpcError::new(
            ErrorCode::RequestCancelled,
            "Request cancelled",
        ));
    }
    Ok(())
}

fn current<T>(receipt: PositionResult<T>) -> Result<T, RpcError> {
    match receipt {
        PositionResult::Current { outcome, .. } => outcome.map_err(position_failure),
        PositionResult::Stale { .. } => Err(RpcError::new(
            ErrorCode::Stale,
            "FSL authoring snapshot changed",
        )),
    }
}

fn position_failure(failure: DocumentFailure) -> RpcError {
    match failure {
        DocumentFailure::Compiler(failure) => stage_failure(&failure),
        DocumentFailure::PositionPreparation(failure) => stage_failure(&failure),
        DocumentFailure::Cst(diagnostic) => {
            RpcError::new(ErrorCode::RequestFailed, diagnostic.to_string())
        }
        DocumentFailure::FormatCandidate { refusal, .. } => position_failure(*refusal),
        DocumentFailure::InvalidPosition { byte_offset } => RpcError::new(
            ErrorCode::InvalidParams,
            format!("FSL refused byte offset {byte_offset}"),
        ),
        DocumentFailure::OutputLimit { cause, .. } => RpcError::new(
            ErrorCode::RequestFailed,
            format!("FSL position answer exceeded its limit ({cause:?})"),
        ),
        DocumentFailure::AuthoringStopped { stop, .. } => bounded_stop_failure(&stop),
        DocumentFailure::NoCheckedView { diagnostics } => {
            let message = diagnostics
                .into_iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            if message.is_empty() {
                RpcError::new(
                    ErrorCode::RequestFailed,
                    "FSL has no checked view at this position",
                )
            } else {
                RpcError::new(ErrorCode::RequestFailed, message)
            }
        }
        DocumentFailure::AmbiguousPositionProfiles { candidates } => {
            let providers = candidates
                .into_iter()
                .map(|entry| match entry {
                    PositionProfile::Scoped {
                        effective,
                        provider,
                    } => format!("{effective} supplied by {provider}"),
                    PositionProfile::Independent => "independent context".into(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            RpcError::new(
                ErrorCode::RequestFailed,
                format!("FSL reports several contexts at this position ({providers})"),
            )
        }
    }
}

fn stage_failure(failure: &FrontEndFailure) -> RpcError {
    match failure {
        StageFailure::Refused(refusal) => diagnostic_error(&refusal.outcome_diagnostics()),
        StageFailure::RefusedWithPayload(refusal, _) => {
            diagnostic_error(&refusal.outcome_diagnostics())
        }
        StageFailure::Limit(limit) | StageFailure::LimitWithPayload(limit, _) => {
            let refusal = CompileRefusal::Limit(limit.clone());
            diagnostic_error(&refusal.outcome_diagnostics())
        }
        StageFailure::Cancelled(_) => {
            RpcError::new(ErrorCode::RequestCancelled, "Request cancelled")
        }
        StageFailure::Stopped(stop) => bounded_stop_failure(stop),
        StageFailure::Fault(fault) => RpcError::new(
            ErrorCode::RequestFailed,
            format!("FSL {} ({})", fault.catalog_code(), fault.invariant()),
        ),
    }
}

fn bounded_stop_failure(stop: &Stop) -> RpcError {
    match stop {
        Stop::Cancelled { .. } => RpcError::new(ErrorCode::RequestCancelled, "Request cancelled"),
        stop => RpcError::new(
            ErrorCode::RequestFailed,
            format!("FSL authoring stopped before producing a complete answer: {stop:?}"),
        ),
    }
}

fn diagnostic_error(diagnostics: &[OutcomeDiagnostic]) -> RpcError {
    if diagnostics.is_empty() {
        return RpcError::new(
            ErrorCode::RequestFailed,
            "FSL could not check this position",
        );
    }
    let message = diagnostics
        .iter()
        .map(|diagnostic| format!("{} ({})", diagnostic.message(), diagnostic.code()))
        .collect::<Vec<_>>()
        .join("\n");
    RpcError::new(ErrorCode::RequestFailed, message)
}
