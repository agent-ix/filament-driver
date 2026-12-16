// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::thread;

use crossbeam_channel::{bounded, select};
use filament_exact::{Cancel, CancelCause};
use ix_trace_rs::implements;
use lsp_types::notification::{
    Cancel as CancelNotification, DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument,
    DidSaveTextDocument, Exit, Initialized, LogMessage, Notification as LspNotification,
    PublishDiagnostics,
};
use lsp_types::request::{
    Completion, Formatting, GotoDefinition, Initialize, References, Request as LspRequest, Shutdown,
};
use lsp_types::{
    CompletionItem, CompletionOptions, Diagnostic, InitializeResult, Location, LogMessageParams,
    MessageType, NumberOrString, OneOf, Position, PublishDiagnosticsParams, ServerCapabilities,
    ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions,
    TextEdit,
};
use serde::Serialize;
use weavatrix_lsp_wire::{JsonRpcMessage, Notification, Request, RequestId, ResponseId};

use crate::document::{Documents, Snapshot, Stamp, Update};
use crate::position::Encoding;
use crate::wire::{self, ErrorCode, Input, Output, RpcError, INCOMING_QUEUE};

const MAX_REQUESTS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Starting,
    AwaitingInitialized,
    Ready,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Operation {
    Diagnostics,
    Format,
    Definition(Position),
    References(Position, bool),
    Complete(Position),
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Answer {
    Diagnostics(Vec<Diagnostic>),
    Format(Vec<TextEdit>),
    Definition(Option<Location>),
    References(Vec<Location>),
    Completion(Vec<CompletionItem>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Instance(u64);

struct Admitted {
    instance: Instance,
    stamp: Stamp,
    cancel: Cancel,
}

struct Scheduled {
    request: RequestId,
    instance: Instance,
    operation: Operation,
}

pub(crate) struct Work {
    pub(crate) snapshot: Snapshot,
    pub(crate) operation: Operation,
    pub(crate) cancel: Cancel,
    pub(crate) encoding: Encoding,
    pub(crate) related_diagnostics: bool,
    request: Option<Scheduled>,
}

struct Running {
    path: PathBuf,
    cancel: Cancel,
}

struct Completed {
    work: Work,
    answer: Result<Answer, RpcError>,
}

struct Session<W> {
    phase: Phase,
    encoding: Encoding,
    related_diagnostics: bool,
    documents: Documents,
    admitted: HashMap<RequestId, Admitted>,
    scheduled: VecDeque<Scheduled>,
    running: Option<Running>,
    instance: u64,
    output: Output<W>,
}

impl<W: Write> Session<W> {
    fn new(writer: W) -> Self {
        Self {
            phase: Phase::Starting,
            encoding: Encoding::Utf16,
            related_diagnostics: false,
            documents: Documents::default(),
            admitted: HashMap::new(),
            scheduled: VecDeque::new(),
            running: None,
            instance: 0,
            output: Output::new(writer),
        }
    }

    #[implements("FR-032-AC-1", "FR-032-AC-9")]
    fn input(&mut self, input: Input) -> io::Result<Option<bool>> {
        match input {
            Input::Message(JsonRpcMessage::Request(request)) => self.request(request)?,
            Input::Message(JsonRpcMessage::Notification(notification)) => {
                return self.notification(notification)
            }
            Input::Message(
                JsonRpcMessage::SuccessResponse(_) | JsonRpcMessage::ErrorResponse(_),
            ) => {}
            Input::Malformed(error) => self.output.failure(ResponseId::Null, error)?,
            Input::Fatal(message) => {
                self.stop_requests()?;
                self.output.failure(
                    ResponseId::Null,
                    RpcError::new(ErrorCode::Parse, "Invalid language server framing"),
                )?;
                eprintln!("fsl-lsp: {message}");
                return Ok(Some(false));
            }
        }
        Ok(None)
    }

    #[implements("FR-032-AC-1", "FR-032-AC-7", "FR-032-AC-9")]
    fn request(&mut self, request: Request) -> io::Result<()> {
        if self.admitted.contains_key(&request.id) {
            return self.output.failure(
                ResponseId::Null,
                RpcError::new(
                    ErrorCode::InvalidRequest,
                    "A request with that ID is already active",
                ),
            );
        }
        match (self.phase, request.method.as_str()) {
            (Phase::Starting, Initialize::METHOD) => return self.initialize(request),
            (Phase::AwaitingInitialized | Phase::Ready, Initialize::METHOD) => {
                return self.fail(
                    request.id,
                    ErrorCode::InvalidRequest,
                    "Server is already initialized",
                )
            }
            (Phase::Starting | Phase::AwaitingInitialized, _) => {
                return self.fail(
                    request.id,
                    ErrorCode::NotInitialized,
                    "Server is not initialized",
                )
            }
            (Phase::Shutdown, _) => {
                return self.fail(
                    request.id,
                    ErrorCode::InvalidRequest,
                    "Server has shut down",
                )
            }
            (Phase::Ready, Shutdown::METHOD) => return self.shutdown(request),
            (Phase::Ready, _) => {}
        }
        let (uri, operation) = match request_operation(&request) {
            Ok(value) => value,
            Err(error) => return self.output.failure(ResponseId::Request(request.id), error),
        };
        let stamp = match self.documents.stamp(uri) {
            Ok(stamp) => stamp,
            Err(error) => {
                return self.fail(request.id, ErrorCode::InvalidParams, error.to_string())
            }
        };
        if self.admitted.len() == MAX_REQUESTS {
            return self.fail(
                request.id,
                ErrorCode::RequestFailed,
                "Language server request queue is full",
            );
        }
        self.instance = self
            .instance
            .checked_add(1)
            .expect("an LSP session cannot receive 2^64 work items");
        let instance = Instance(self.instance);
        self.admitted.insert(
            request.id.clone(),
            Admitted {
                instance,
                stamp,
                cancel: Cancel::new(),
            },
        );
        self.scheduled.push_back(Scheduled {
            request: request.id,
            instance,
            operation,
        });
        Ok(())
    }

    #[implements("FR-032-AC-1", "FR-032-AC-6")]
    fn initialize(&mut self, request: Request) -> io::Result<()> {
        let params =
            match wire::params::<<Initialize as LspRequest>::Params>(request.params.as_ref()) {
                Ok(params) => params,
                Err(error) => return self.output.failure(ResponseId::Request(request.id), error),
            };
        self.documents = match Documents::configured(params.initialization_options) {
            Ok(documents) => documents,
            Err(error) => {
                return self.fail(
                    request.id,
                    ErrorCode::InvalidParams,
                    format!("Invalid initialization options: {error}"),
                )
            }
        };
        let encodings = params
            .capabilities
            .general
            .and_then(|general| general.position_encodings)
            .unwrap_or_default();
        self.encoding = Encoding::negotiate(&encodings);
        self.related_diagnostics = params
            .capabilities
            .text_document
            .and_then(|text| text.publish_diagnostics)
            .and_then(|diagnostics| diagnostics.related_information)
            .unwrap_or(false);
        self.phase = Phase::AwaitingInitialized;
        self.output.reply(
            request.id,
            &InitializeResult {
                capabilities: ServerCapabilities {
                    position_encoding: Some(self.encoding.protocol()),
                    text_document_sync: Some(TextDocumentSyncCapability::Options(
                        TextDocumentSyncOptions {
                            open_close: Some(true),
                            change: Some(TextDocumentSyncKind::INCREMENTAL),
                            save: Some(lsp_types::TextDocumentSyncSaveOptions::SaveOptions(
                                lsp_types::SaveOptions {
                                    include_text: Some(false),
                                },
                            )),
                            ..TextDocumentSyncOptions::default()
                        },
                    )),
                    document_formatting_provider: Some(OneOf::Left(true)),
                    definition_provider: Some(OneOf::Left(true)),
                    references_provider: Some(OneOf::Left(true)),
                    completion_provider: Some(CompletionOptions::default()),
                    ..ServerCapabilities::default()
                },
                server_info: Some(ServerInfo {
                    name: "fsl-lsp".into(),
                    version: Some(env!("CARGO_PKG_VERSION").into()),
                }),
            },
        )
    }

    #[implements("FR-032-AC-1", "FR-032-AC-7")]
    fn shutdown(&mut self, request: Request) -> io::Result<()> {
        if request.params.is_some() {
            return self.fail(
                request.id,
                ErrorCode::InvalidParams,
                "Shutdown has no parameters",
            );
        }
        self.phase = Phase::Shutdown;
        self.stop_requests()?;
        self.output.reply(request.id, &())
    }

    #[implements("FR-032-AC-1", "FR-032-AC-2", "FR-032-AC-7", "FR-032-AC-9")]
    fn notification(&mut self, notification: Notification) -> io::Result<Option<bool>> {
        if notification.method == Exit::METHOD {
            if notification.params.is_some() {
                self.log("Exit has no parameters")?;
                return Ok(None);
            }
            self.stop_requests()?;
            return Ok(Some(self.phase == Phase::Shutdown));
        }
        if self.phase == Phase::AwaitingInitialized && notification.method == Initialized::METHOD {
            match wire::params::<<Initialized as LspNotification>::Params>(
                notification.params.as_ref(),
            ) {
                Ok(_) => self.phase = Phase::Ready,
                Err(error) => self.log(error.message)?,
            }
            return Ok(None);
        }
        if self.phase != Phase::Ready {
            return Ok(None);
        }
        if notification.method == CancelNotification::METHOD {
            match wire::params::<<CancelNotification as LspNotification>::Params>(
                notification.params.as_ref(),
            ) {
                Ok(params) => {
                    let id = match params.id {
                        NumberOrString::Number(id) => RequestId::Integer(id),
                        NumberOrString::String(id) => RequestId::String(id),
                    };
                    self.terminate(&id, ErrorCode::RequestCancelled)?;
                }
                Err(error) => self.log(error.message)?,
            }
        } else {
            match self.document_notification(&notification) {
                Ok(update) => self.apply(update)?,
                Err(error) => self.log(error.message)?,
            }
        }
        Ok(None)
    }

    fn document_notification(&mut self, notification: &Notification) -> Result<Update, RpcError> {
        let raw = notification.params.as_ref();
        let update = match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let params = wire::params::<<DidOpenTextDocument as LspNotification>::Params>(raw)?
                    .text_document;
                self.documents.open(params.uri, params.version, params.text)
            }
            DidChangeTextDocument::METHOD => {
                let params =
                    wire::params::<<DidChangeTextDocument as LspNotification>::Params>(raw)?;
                self.documents.change(
                    params.text_document.uri,
                    params.text_document.version,
                    params.content_changes,
                    self.encoding,
                )
            }
            DidSaveTextDocument::METHOD => {
                let params = wire::params::<<DidSaveTextDocument as LspNotification>::Params>(raw)?;
                self.documents
                    .save(params.text_document.uri)
                    .map(|()| Update::default())
            }
            DidCloseTextDocument::METHOD => {
                let params =
                    wire::params::<<DidCloseTextDocument as LspNotification>::Params>(raw)?;
                self.documents.close(params.text_document.uri)
            }
            _ => Ok(Update::default()),
        };
        update.map_err(|error| RpcError::new(ErrorCode::InvalidParams, error.to_string()))
    }

    #[implements("FR-032-AC-2", "FR-032-AC-10")]
    fn apply(&mut self, update: Update) -> io::Result<()> {
        let obsolete = self
            .admitted
            .iter()
            .filter(|(_, pending)| update.invalidated.contains(&pending.stamp.path))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in obsolete {
            self.terminate(&id, ErrorCode::Stale)?;
        }
        if let Some(running) = &self.running {
            if update.invalidated.contains(&running.path) {
                running.cancel.cancel(CancelCause::Requested);
            }
        }
        for stamp in update.cleared {
            self.publish(&stamp, Vec::new())?;
        }
        Ok(())
    }

    #[implements("FR-032-AC-7", "FR-032-AC-10")]
    fn terminate(&mut self, id: &RequestId, code: ErrorCode) -> io::Result<()> {
        let Some(pending) = self.admitted.remove(id) else {
            return Ok(());
        };
        pending.cancel.cancel(CancelCause::Requested);
        self.scheduled
            .retain(|job| job.instance != pending.instance);
        let message = if code == ErrorCode::Stale {
            "Document changed before the response was committed"
        } else {
            "Request cancelled"
        };
        self.fail(id.clone(), code, message)
    }

    fn stop_requests(&mut self) -> io::Result<()> {
        if let Some(running) = &self.running {
            running.cancel.cancel(CancelCause::Requested);
        }
        let mut pending: Vec<_> = self
            .admitted
            .iter()
            .map(|(id, pending)| (pending.instance.0, id.clone()))
            .collect();
        pending.sort_by_key(|(instance, _)| *instance);
        for (_, id) in pending {
            self.terminate(&id, ErrorCode::RequestCancelled)?;
        }
        Ok(())
    }

    fn take_work(&mut self) -> Option<Work> {
        if self.running.is_some() || self.phase != Phase::Ready {
            return None;
        }
        let (request, snapshot, operation, cancel) = match self.scheduled.pop_front() {
            Some(job) => {
                let pending = self
                    .admitted
                    .get(&job.request)
                    .expect("terminal requests are removed from the scheduler");
                let snapshot = self
                    .documents
                    .snapshot(&pending.stamp)
                    .expect("invalidated requests are removed from the scheduler");
                let operation = job.operation;
                (Some(job), snapshot, operation, pending.cancel.clone())
            }
            None => {
                let stamp = self.documents.next_dirty()?;
                let snapshot = self
                    .documents
                    .snapshot(&stamp)
                    .expect("the dirty marker names the current document");
                (None, snapshot, Operation::Diagnostics, Cancel::new())
            }
        };
        self.running = Some(Running {
            path: snapshot.stamp.path.clone(),
            cancel: cancel.clone(),
        });
        Some(Work {
            snapshot,
            operation,
            cancel,
            encoding: self.encoding,
            related_diagnostics: self.related_diagnostics,
            request,
        })
    }

    #[implements("FR-032-AC-3", "FR-032-AC-7", "FR-032-AC-10")]
    fn finish(&mut self, completed: Completed) -> io::Result<()> {
        self.running = None;
        let Completed { work, answer } = completed;
        if let Some(job) = work.request {
            if !self
                .admitted
                .get(&job.request)
                .is_some_and(|pending| pending.instance == job.instance)
            {
                return Ok(());
            }
            if work.cancel.cause().is_some() {
                return self.terminate(&job.request, ErrorCode::RequestCancelled);
            }
            if !self.documents.is_current(&work.snapshot) {
                return self.terminate(&job.request, ErrorCode::Stale);
            }
            self.admitted.remove(&job.request);
            return match answer {
                Ok(result) => self.output.reply(job.request, &result),
                Err(error) => self.output.failure(ResponseId::Request(job.request), error),
            };
        }
        if self.phase == Phase::Ready
            && work.cancel.cause().is_none()
            && self.documents.is_current(&work.snapshot)
        {
            match answer {
                Ok(Answer::Diagnostics(diagnostics)) => {
                    self.publish(&work.snapshot.stamp, diagnostics)?
                }
                Err(error) => self.log(error.message)?,
                Ok(_) => {
                    return Err(io::Error::other(
                        "FSL worker returned the wrong operation result",
                    ))
                }
            }
        }
        Ok(())
    }

    #[implements("FR-032-AC-2", "FR-032-AC-3")]
    fn publish(&mut self, stamp: &Stamp, diagnostics: Vec<Diagnostic>) -> io::Result<()> {
        let nonempty = !diagnostics.is_empty();
        let mut params =
            PublishDiagnosticsParams::new(stamp.uri.clone(), diagnostics, Some(stamp.version));
        if self.output.notify::<PublishDiagnostics>(&params)? {
            self.documents.set_publication(stamp, nonempty);
        } else {
            params.diagnostics.clear();
            self.output.notify::<PublishDiagnostics>(&params)?;
            self.documents.set_publication(stamp, false);
            self.log("FSL diagnostics exceed the language server response limit")?;
        }
        Ok(())
    }

    fn log(&mut self, message: impl Into<String>) -> io::Result<()> {
        self.output.notify::<LogMessage>(&LogMessageParams {
            typ: MessageType::WARNING,
            message: message.into(),
        })?;
        Ok(())
    }

    fn fail(
        &mut self,
        id: RequestId,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> io::Result<()> {
        self.output
            .failure(ResponseId::Request(id), RpcError::new(code, message))
    }
}

impl<W> Drop for Session<W> {
    fn drop(&mut self) {
        if let Some(running) = &self.running {
            running.cancel.cancel(CancelCause::Requested);
        }
    }
}

fn request_operation(request: &Request) -> Result<(lsp_types::Uri, Operation), RpcError> {
    let raw = request.params.as_ref();
    match request.method.as_str() {
        Formatting::METHOD => {
            let params = wire::params::<<Formatting as LspRequest>::Params>(raw)?;
            Ok((params.text_document.uri, Operation::Format))
        }
        GotoDefinition::METHOD => {
            let params = wire::params::<<GotoDefinition as LspRequest>::Params>(raw)?
                .text_document_position_params;
            Ok((
                params.text_document.uri,
                Operation::Definition(params.position),
            ))
        }
        References::METHOD => {
            let params = wire::params::<<References as LspRequest>::Params>(raw)?;
            let at = params.text_document_position;
            Ok((
                at.text_document.uri,
                Operation::References(at.position, params.context.include_declaration),
            ))
        }
        Completion::METHOD => {
            let params =
                wire::params::<<Completion as LspRequest>::Params>(raw)?.text_document_position;
            Ok((
                params.text_document.uri,
                Operation::Complete(params.position),
            ))
        }
        _ => Err(RpcError::new(ErrorCode::UnknownMethod, "Method not found")),
    }
}

#[implements("FR-032-AC-1", "FR-032-AC-7", "FR-032-AC-10")]
pub(crate) fn run(
    input: impl Read + Send + 'static,
    output: impl Write,
    mut evaluate: impl FnMut(&Work) -> Result<Answer, RpcError> + Send + 'static,
) -> io::Result<bool> {
    let (input_tx, input_rx) = bounded(INCOMING_QUEUE);
    let (work_tx, work_rx) = bounded::<Work>(1);
    let (answer_tx, answer_rx) = bounded(1);
    thread::Builder::new()
        .name("fsl-lsp-input".into())
        .spawn(move || wire::read_frames(input, &input_tx))?;
    thread::Builder::new()
        .name("fsl-lsp-worker".into())
        .spawn(move || {
            for work in work_rx {
                let answer = if work.cancel.cause().is_some() {
                    Err(RpcError::new(
                        ErrorCode::RequestCancelled,
                        "Request cancelled",
                    ))
                } else {
                    evaluate(&work)
                };
                if answer_tx.send(Completed { work, answer }).is_err() {
                    break;
                }
            }
        })?;
    let mut session = Session::new(output);
    loop {
        if let Some(work) = session.take_work() {
            work_tx.send(work).map_err(io::Error::other)?;
        }
        select! {
            recv(input_rx) -> received => match received {
                Ok(input) => if let Some(success) = session.input(input)? { return Ok(success); },
                Err(_) => {
                    session.stop_requests()?;
                    return Ok(session.phase == Phase::Shutdown);
                }
            },
            recv(answer_rx) -> received => {
                let answer = received.map_err(io::Error::other)?;
                // Settle the controls already received before this completion can publish.
                for input in input_rx.try_iter().take(INCOMING_QUEUE) {
                    if let Some(success) = session.input(input)? { return Ok(success); }
                }
                session.finish(answer)?;
            }
        }
    }
}

#[cfg(test)]
mod tests;
