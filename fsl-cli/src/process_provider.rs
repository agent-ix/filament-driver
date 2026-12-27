// SPDX-License-Identifier: AGPL-3.0-or-later
//! Generic `filament-plugin-host` adapter for the driver's process-provider seam.

mod response;
use response::retain_fr331_response;

use std::convert::Infallible;
use std::ffi::OsString;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;

use filament_driver::{
    ProcessProvider, ProcessProviderLimits, ProcessProviderRequest, ProcessProviderSession,
    ProviderResults,
};
use filament_exact::Cancel;
use filament_plugin_host::{
    FrameLimits, PluginError, PluginSession, RunLimits, SessionFinished, SessionStart,
};
use fsl_foundation::BackendId;
use fsl_route::{BackendDescriptor, ProviderOrigin};
use ix_trace_rs::implements;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde::Serialize;

/// Locates the Cargo-built process fixture binary of the `fsl-cli-process-fixture` workspace
/// package. Cargo places every package binary in the profile directory, an ancestor of the
/// unit-test executable under both the classic `deps` and the per-package
/// `build/<package>/<hash>/out` layouts. `fsl-cli` does not depend on that package, so a test run
/// scoped to `fsl-cli` does not build it. A run that includes the package's own test (`cargo test`
/// at the workspace root, or `-p fsl-cli-process-fixture`) builds it, as does
/// `cargo build -p fsl-cli-process-fixture`.
#[cfg(test)]
pub(crate) fn fixture_executable() -> std::path::PathBuf {
    let executable = std::env::current_exe().expect("test executable");
    let name = format!("fsl-cli-process-fixture{}", std::env::consts::EXE_SUFFIX);
    executable
        .ancestors()
        .skip(1)
        .map(|directory| directory.join(&name))
        .find(|candidate| candidate.is_file())
        .expect(
            "Cargo built the fsl-cli-process-fixture binary in an ancestor of the test executable",
        )
}

/// Closed FR-331 result values retained before a FSL mapping is available.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Fr331ResultKind {
    Proved,
    Refuted,
    Tested,
    Measured,
    Inconclusive,
    Unsupported,
    Declined,
    Incomplete,
    Failed,
}

/// One result or disposition for a routed item, plus its exact received envelope.
#[derive(Clone, Debug)]
pub(crate) struct ProcessProviderOutcome {
    pub(crate) item: ProcessProviderItemOutcome,
    pub(crate) response: Arc<serde_json::Value>,
}

/// Build one request body from retained driver and FSL values.
pub(crate) fn encode_fr331_request(
    request: ProcessProviderRequest<'_>,
) -> Result<crate::backend_provider::RequestStage, String> {
    crate::backend_provider::RequestStage::from_process_request(&request)
        .map_err(|error| error.to_string())
}

/// Validate an FR-331 outcome against the one admitted hello identity.
#[implements("FR-006-AC-31", "FR-006-AC-32")]
pub(crate) fn validate_fr331_response(
    manifest: &crate::backend_provider::ManifestStage,
    response: &serde_json::Value,
) -> Result<(), String> {
    let admitted_identity = manifest
        .manifest
        .first()
        .and_then(|descriptor| descriptor.get("backend"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the provider's admitted hello names no backend".to_owned())?;
    let results = retain_fr331_response(response.clone(), &BackendId::new(admitted_identity))?;
    if let Some(item) = results
        .items
        .iter()
        .find(|item| item.backend.id().as_str() != admitted_identity)
    {
        return Err(format!(
            "the provider's answer to request {} names backend `{}`, but the provider registered as `{admitted_identity}`",
            item.request_index,
            item.backend.id().as_str()
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(item) = results
        .items
        .iter()
        .find(|item| !seen.insert(item.request_index))
    {
        return Err(format!(
            "the provider answered request {} more than once",
            item.request_index
        ));
    }
    Ok(())
}

/// Retain the full FR-331 outcome without selecting FSL terminals.
#[implements("FR-006-AC-31", "FR-006-AC-32")]
pub(crate) fn convert_fr331_response(
    response: serde_json::Value,
    backend: &BackendId,
) -> Result<ProviderResults<ProcessProviderOutcome, String>, String> {
    retain_fr331_response(response, backend)
}

/// One FR-331 item state: a result, with the capability kind it answers,
/// or a disposition, which settles no claim.
#[derive(Clone, Debug)]
pub(crate) enum ProcessProviderItemOutcome {
    Result {
        capability_kind: String,
        kind: Fr331ResultKind,
    },
    SupportedWithoutResult,
    Disposition,
}

type ProviderWireTypes<M, Q, R, F, A, V, I, E> = fn() -> (M, Q, R, F, A, V, I, E);
type SessionWireTypes<Q, R, V, I, E> = fn() -> (Q, R, V, I, E);

/// Why hello admission did not provide a caller-admitted process descriptor.
#[derive(Debug, thiserror::Error)]
pub enum AdmissionFailure<E> {
    /// The caller's FSL admission boundary rejected the manifest.
    #[error("{0}")]
    Caller(E),
    /// The returned descriptor did not carry the caller-supplied Process origin.
    #[error("the admitted descriptor does not have process origin")]
    WrongOrigin,
}

/// Error returned by the generic host adapter.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError<A, V, F> {
    /// Starting the explicit-path process or admitting its hello failed.
    #[error("plugin session start failed: {0}")]
    Start(PluginError<AdmissionFailure<A>, Infallible, F>),
    /// The typed FR-331 request could not be projected from retained driver inputs.
    #[error("plugin request projection failed: {0}")]
    Encode(V),
    /// The FR-331 result could not be retained in the shared provider carrier.
    #[error("plugin result conversion failed: {0}")]
    Convert(V),
    /// Sending a request, validating its result, or process cleanup failed.
    #[error("plugin request failed: {0}")]
    Request(PluginError<AdmissionFailure<A>, V, F>),
    /// Graceful shutdown or diagnostic capture failed.
    #[error("plugin shutdown failed: {0}")]
    Shutdown(PluginError<AdmissionFailure<A>, Infallible, F>),
    /// The host reported successful admission without invoking its admitter.
    #[error("plugin host completed admission without returning a descriptor")]
    MissingAdmittedDescriptor,
}

/// A process provider adapter parameterized by caller-owned FR-331 types and
/// conversion functions. This type defines no manifest, request, result or
/// fault wire schema.
pub struct HostProcessProvider<M, Q, R, F, A, V, I, E, Admit, Encode, Validate, Convert> {
    admit: Arc<Admit>,
    encode: Arc<Encode>,
    validate: Arc<Validate>,
    convert: Arc<Convert>,
    signals: crate::signals::SignalContext,
    // This function-pointer marker keeps the wire types covariant without
    // imposing their Send/Sync bounds on the adapter itself.
    #[allow(clippy::type_complexity)]
    _wire_types: PhantomData<ProviderWireTypes<M, Q, R, F, A, V, I, E>>,
}

impl<M, Q, R, F, A, V, I, E, Admit, Encode, Validate, Convert>
    HostProcessProvider<M, Q, R, F, A, V, I, E, Admit, Encode, Validate, Convert>
{
    /// Build the adapter from FSL admission and caller-owned typed FR-331
    /// request/result conversions.
    pub fn new(
        signals: crate::signals::SignalContext,
        admit: Admit,
        encode: Encode,
        validate: Validate,
        convert: Convert,
    ) -> Self {
        Self {
            admit: Arc::new(admit),
            encode: Arc::new(encode),
            validate: Arc::new(validate),
            convert: Arc::new(convert),
            signals,
            _wire_types: PhantomData,
        }
    }
}

impl<M, Q, R, F, A, V, I, E, Admit, Encode, Validate, Convert> ProcessProvider
    for HostProcessProvider<M, Q, R, F, A, V, I, E, Admit, Encode, Validate, Convert>
where
    M: DeserializeOwned,
    Q: Serialize,
    R: DeserializeOwned,
    F: DeserializeOwned,
    Admit: Fn(&M) -> Result<(BackendDescriptor, filament_driver::ProviderManifest), A> + 'static,
    Encode: for<'a> Fn(ProcessProviderRequest<'a>) -> Result<Q, V> + 'static,
    Validate: Fn(&M, &R) -> Result<(), V> + 'static,
    Convert: Fn(R, &BackendId) -> Result<ProviderResults<I, E>, V> + 'static,
{
    type Session = HostProcessSession<M, Q, R, F, A, V, I, E, Encode, Validate, Convert>;
    type Error = AdapterError<A, V, F>;

    fn start(
        &self,
        executable: &Path,
        arguments: &[OsString],
        limits: ProcessProviderLimits,
        cancel: &Cancel,
    ) -> Result<Self::Session, Self::Error> {
        let active = self.signals.activate(cancel.clone());
        let mut admitted = None;
        let host = PluginSession::start(
            SessionStart {
                executable,
                arguments,
                limits: RunLimits {
                    frames: FrameLimits {
                        max_frame_bytes: limits.max_frame_bytes,
                        max_total_bytes: limits.max_total_bytes,
                    },
                    max_stderr_bytes: limits.max_stderr_bytes,
                    max_memory_bytes: limits.max_memory_bytes,
                    memory_limit_requested: limits.memory_limit_requested,
                    max_cpu_ms: limits.max_cpu_ms,
                    cancellation_grace: limits.cancellation_grace,
                },
                cancel,
            },
            |manifest| {
                let (descriptor, retained_manifest) =
                    (self.admit)(manifest).map_err(AdmissionFailure::Caller)?;
                if descriptor.origin() != ProviderOrigin::Process {
                    return Err(AdmissionFailure::WrongOrigin);
                }
                admitted = Some((descriptor, retained_manifest));
                Ok(())
            },
        )
        .map_err(AdapterError::Start)?;
        let (descriptor, manifest) = admitted.ok_or(AdapterError::MissingAdmittedDescriptor)?;
        Ok(HostProcessSession {
            host,
            descriptor,
            manifest,
            signals: self.signals.clone(),
            encode: Arc::clone(&self.encode),
            validate: Arc::clone(&self.validate),
            convert: Arc::clone(&self.convert),
            active,
            _wire_types: PhantomData,
        })
    }
}

/// An admitted host session implementing the driver-owned process seam.
pub struct HostProcessSession<M, Q, R, F, A, V, I, E, Encode, Validate, Convert> {
    host: PluginSession<M, F, AdmissionFailure<A>>,
    descriptor: BackendDescriptor,
    manifest: filament_driver::ProviderManifest,
    signals: crate::signals::SignalContext,
    encode: Arc<Encode>,
    validate: Arc<Validate>,
    convert: Arc<Convert>,
    active: crate::signals::ActiveSession,
    _wire_types: PhantomData<SessionWireTypes<Q, R, V, I, E>>,
}

impl<M, Q, R, F, A, V, I, E, Encode, Validate, Convert>
    HostProcessSession<M, Q, R, F, A, V, I, E, Encode, Validate, Convert>
where
    M: DeserializeOwned,
    F: DeserializeOwned,
{
    /// Transport an opaque FSL request through the same bounded session.
    /// FSL alone reads the hybrid result and admits its semantic evidence.
    #[implements("FR-006-AC-30", "FR-006-AC-31")]
    pub(crate) fn exchange_hybrid(
        &mut self,
        request: &[u8],
        cancel: &Cancel,
    ) -> Result<Vec<u8>, fsl_analyze::analyze::HybridExchangeError> {
        use fsl_analyze::analyze::HybridExchangeError;
        use fsl_replay_base::proof_result::ToolFailure;

        let _request_active = self.signals.activate(cancel.clone());
        let body: serde_json::Value = serde_json::from_slice(request)
            .map_err(|_| HybridExchangeError::ToolFailure(ToolFailure::MalformedBody))?;
        let deadline_ms = body
            .pointer("/request/deadline_ms")
            .and_then(serde_json::Value::as_u64)
            .ok_or(HybridExchangeError::ToolFailure(ToolFailure::MalformedBody))?;
        let result: serde_json::Value = self
            .host
            .request_with_timeout(
                &body,
                cancel,
                std::time::Duration::from_millis(deadline_ms),
                |_, _: &serde_json::Value| Ok::<_, Infallible>(()),
            )
            .map_err(
                |error| match transport_outcome(error.primary_cause(), cancel) {
                    TransportOutcome::Cancelled { source } => {
                        let _ = cancel.poll();
                        HybridExchangeError::Cancelled { source }
                    }
                    TransportOutcome::TimedOut => HybridExchangeError::TimedOut,
                    TransportOutcome::ToolFailure(failure) => {
                        HybridExchangeError::ToolFailure(failure)
                    }
                },
            )?;
        // The host admits only exact canonical frames. Re-encoding their
        // opaque body preserves every member while the host owns byte limits.
        filament_canonical::to_vec(&result, filament_canonical::Limits::new(u64::MAX))
            .map_err(|_| HybridExchangeError::ToolFailure(ToolFailure::MalformedBody))
    }
    /// The admitted host's actual process-memory enforcement status.
    pub(crate) fn memory_enforcement(&self) -> filament_plugin_host::MemoryEnforcement {
        self.host.memory_enforcement()
    }
}

/// How one process-transport failure settles (FSpec FR-462 "Failures" and
/// "Lifecycle"). The general and the hybrid process paths both use it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransportOutcome {
    /// The item settles `failed` with `tool-failure{defect}`.
    ToolFailure(fsl_replay_base::proof_result::ToolFailure),
    /// A deadline overrun: the item settles `incomplete` with cause
    /// `timed-out`.
    TimedOut,
    /// The run's cancellation ended the exchange: the item settles
    /// `incomplete` with the cause the caller's handle recorded.
    Cancelled {
        /// The cause the caller's handle recorded.
        source: filament_exact::CancelCause,
    },
}

/// The one mapping from a host failure of an open request to its settlement.
///
/// The run's own cancellation takes precedence over whatever the host
/// reported while ending the process. A deadline overrun is `incomplete`;
/// every other defect is `failed` with its FSpec FR-462 defect.
#[implements(
    "FR-006-AC-30",
    "FR-006-AC-31",
    "FSpec-FR-305-AC-3",
    "FSpec-FR-462-AC-4",
    "FSpec-FR-462-AC-5",
    "FSpec-FR-462-AC-8"
)]
pub(crate) fn transport_outcome<A, V, F>(
    error: &PluginError<A, V, F>,
    cancel: &Cancel,
) -> TransportOutcome {
    if let Some(source) = cancel.cause() {
        return TransportOutcome::Cancelled { source };
    }
    match host_end(error) {
        HostEnd::Tool(defect) => TransportOutcome::ToolFailure(defect),
        HostEnd::DeadlineOverrun => TransportOutcome::TimedOut,
        HostEnd::Cancelled => {
            // The host ended the request on a cancellation the run's handle
            // has not recorded: record it, so the item settles with its cause
            // and never as a malformed frame.
            cancel.cancel(filament_exact::CancelCause::Requested);
            let source = cancel
                .cause()
                .unwrap_or(filament_exact::CancelCause::Requested);
            TransportOutcome::Cancelled { source }
        }
    }
}

/// How a host failure ends an open request.
enum HostEnd {
    /// The item settles `failed` with this tool failure.
    Tool(fsl_replay_base::proof_result::ToolFailure),
    /// The request outlived its deadline.
    DeadlineOverrun,
    /// The host ended the request because it was cancelled.
    Cancelled,
}

/// The one exhaustive classification of a host failure.
#[implements("FR-006-AC-30", "FR-006-AC-31")]
fn host_end<A, V, F>(error: &PluginError<A, V, F>) -> HostEnd {
    use filament_plugin_host::FrameError;
    use fsl_replay_base::proof_result::ToolFailure;

    HostEnd::Tool(match error {
        PluginError::Frame(FrameError::FrameTooLarge { actual, maximum }) => {
            ToolFailure::FrameLength {
                limit: *maximum,
                value: *actual,
            }
        }
        PluginError::Frame(FrameError::RunTooLarge { actual, maximum }) => {
            ToolFailure::TotalBytes {
                limit: *maximum,
                value: *actual,
            }
        }
        PluginError::Frame(FrameError::NonCanonical) => ToolFailure::NoncanonicalFrame,
        PluginError::Frame(FrameError::WrongProtocol(_)) => ToolFailure::UnknownProtocol,
        PluginError::UnexpectedId { .. } => ToolFailure::UnknownRequestId,
        PluginError::UnexpectedKind { .. } => ToolFailure::UnknownFrameKind,
        PluginError::Exited(status) if status.code().is_none() => ToolFailure::Crash,
        PluginError::Exited(status) if !status.success() => ToolFailure::NonzeroExit,
        PluginError::MissingFrame | PluginError::Exited(_) => ToolFailure::MissingTerminalRecord,
        PluginError::SessionClosed => ToolFailure::Crash,
        PluginError::Fault(_) | PluginError::ResultValidation(_) => ToolFailure::MalformedBody,
        PluginError::WithDiagnostics { cause, .. } => return host_end(cause),
        PluginError::BareExecutableName(_)
        | PluginError::UnsupportedPlatform { .. }
        | PluginError::ShellScriptExecutable(_)
        | PluginError::MissingManifest
        | PluginError::Spawn { .. }
        | PluginError::MissingPipe(_)
        | PluginError::Wait(_)
        | PluginError::RequestIdsExhausted
        | PluginError::UnexpectedFrame
        | PluginError::GraceExpired
        | PluginError::ShutdownTimeout
        | PluginError::ProcessTreeCleanupTimeout
        | PluginError::ManifestAdmission(_)
        | PluginError::Json(_)
        | PluginError::TimerThread
        | PluginError::ReaderThread
        | PluginError::WriterThread
        | PluginError::WriterUnresponsive
        | PluginError::WorkerJoinTimeout(_)
        | PluginError::WorkerSpawn { .. }
        | PluginError::CaptureThread
        | PluginError::Stderr(_)
        | PluginError::Frame(_) => ToolFailure::MalformedFrame,
        PluginError::TimedOut => return HostEnd::DeadlineOverrun,
        PluginError::Cancelled => return HostEnd::Cancelled,
    })
}

/// The settlement of a failed `invoke`: a host failure goes through
/// [`transport_outcome`]; a result the driver could not retain, or a request
/// it could not project, is a malformed body.
#[implements("FR-006-AC-30", "FR-006-AC-31")]
pub(crate) fn adapter_outcome<A, V, F>(
    error: &AdapterError<A, V, F>,
    cancel: &Cancel,
) -> TransportOutcome {
    match error {
        AdapterError::Request(host) => transport_outcome(host.primary_cause(), cancel),
        AdapterError::Start(host) | AdapterError::Shutdown(host) => {
            transport_outcome(host.primary_cause(), cancel)
        }
        AdapterError::Encode(_)
        | AdapterError::Convert(_)
        | AdapterError::MissingAdmittedDescriptor => cancel.cause().map_or(
            TransportOutcome::ToolFailure(
                fsl_replay_base::proof_result::ToolFailure::MalformedBody,
            ),
            |source| TransportOutcome::Cancelled { source },
        ),
    }
}

/// What a process provider did wrong, in user terms, for a host failure.
///
/// `PluginError`'s own `Display` cannot be used at concrete types (its
/// recursive `WithDiagnostics` bound overflows), so each failure is named
/// here; the match is exhaustive so a new host failure needs a message.
pub(crate) fn describe_host_failure<A, V, F>(error: &PluginError<A, V, F>) -> String
where
    A: std::fmt::Display,
    V: std::fmt::Display,
{
    match error {
        PluginError::WithDiagnostics { cause, .. } => describe_host_failure(cause),
        PluginError::UnsupportedPlatform { limit, platform } => {
            format!("{limit} cannot be enforced on {platform}")
        }
        PluginError::BareExecutableName(path) => {
            format!("its path `{}` has no directory component", path.display())
        }
        PluginError::ShellScriptExecutable(path) => format!(
            "`{}` is a Windows batch script, which would run through a command shell",
            path.display()
        ),
        PluginError::Spawn { source, .. } => format!("it could not be launched: {source}"),
        PluginError::MissingManifest => "it sent no hello".to_owned(),
        PluginError::MissingPipe(pipe) => format!("its {pipe} pipe was not available"),
        PluginError::SessionClosed => "its session was already closed".to_owned(),
        PluginError::Frame(frame) => frame.to_string(),
        PluginError::Wait(source) => format!("waiting for it failed: {source}"),
        PluginError::MissingFrame => {
            "it closed its output before sending the expected message".to_owned()
        }
        PluginError::Exited(status) => format!("it stopped early with {status}"),
        PluginError::UnexpectedKind { expected, actual } => format!(
            "it sent a `{}` message where a `{}` message was expected",
            kind_name(*actual),
            kind_name(*expected)
        ),
        PluginError::UnexpectedId { expected, actual } => {
            format!("it answered request id {actual} where {expected} was expected")
        }
        PluginError::RequestIdsExhausted => "its session ran out of request ids".to_owned(),
        PluginError::UnexpectedFrame => "it sent another message after its result".to_owned(),
        PluginError::GraceExpired => {
            "it did not stop within the cancellation grace period".to_owned()
        }
        PluginError::ShutdownTimeout => {
            "it did not exit within the shutdown grace period".to_owned()
        }
        PluginError::ProcessTreeCleanupTimeout => {
            "its process group did not stop within the one-second cleanup limit".to_owned()
        }
        PluginError::Cancelled => "the run was cancelled".to_owned(),
        PluginError::TimedOut => "it exceeded its deadline".to_owned(),
        PluginError::Fault(_) => "it sent a fault".to_owned(),
        PluginError::ManifestAdmission(refusal) => format!("its hello was refused: {refusal}"),
        PluginError::ResultValidation(refusal) => format!("its result was refused: {refusal}"),
        PluginError::Json(source) => format!("its message could not be read: {source}"),
        PluginError::TimerThread => "the host's request timer stopped unexpectedly".to_owned(),
        PluginError::ReaderThread => "the host's output reader stopped unexpectedly".to_owned(),
        PluginError::WriterThread => "the host's input writer stopped unexpectedly".to_owned(),
        PluginError::WriterUnresponsive => {
            "writing to it did not complete within the grace period".to_owned()
        }
        PluginError::WorkerJoinTimeout(worker) => {
            format!("the host's {worker} worker did not stop within the cleanup grace")
        }
        PluginError::WorkerSpawn { worker, source } => {
            format!("the host's {worker} worker could not start: {source}")
        }
        PluginError::CaptureThread => {
            "the host's error-output capture stopped unexpectedly".to_owned()
        }
        PluginError::Stderr(source) => format!("reading its error output failed: {source}"),
    }
}

/// The wire name of a plugin message kind.
fn kind_name(kind: filament_plugin_host::Kind) -> &'static str {
    use filament_plugin_host::Kind;

    match kind {
        Kind::Hello => "hello",
        Kind::Request => "request",
        Kind::Result => "result",
        Kind::Cancel => "cancel",
        Kind::Shutdown => "shutdown",
        Kind::Fault => "fault",
    }
}

impl<M, Q, R, F, A, V, I, E, Encode, Validate, Convert> ProcessProviderSession
    for HostProcessSession<M, Q, R, F, A, V, I, E, Encode, Validate, Convert>
where
    M: DeserializeOwned,
    Q: Serialize,
    R: DeserializeOwned,
    F: DeserializeOwned,
    Encode: for<'a> Fn(ProcessProviderRequest<'a>) -> Result<Q, V>,
    Validate: Fn(&M, &R) -> Result<(), V>,
    Convert: Fn(R, &BackendId) -> Result<ProviderResults<I, E>, V>,
{
    type Error = AdapterError<A, V, F>;
    type ItemResult = I;
    type ItemFailure = E;
    type Diagnostics = SessionFinished<M>;

    fn descriptor(&self) -> &BackendDescriptor {
        &self.descriptor
    }

    fn manifest(&self) -> &filament_driver::ProviderManifest {
        &self.manifest
    }

    #[implements("FR-006-AC-30")]
    fn invoke(
        &mut self,
        request: ProcessProviderRequest<'_>,
    ) -> Result<ProviderResults<Self::ItemResult, Self::ItemFailure>, Self::Error> {
        let cancel = request.cancel;
        let deadline = std::time::Duration::from_millis(request.request.deadline_ms());
        let _request_active = self.signals.activate(cancel.clone());
        let body = (self.encode)(request).map_err(AdapterError::Encode)?;
        // The request carries the run's deadline, and the host ends the process
        // when it passes (FSpec FR-462 "Lifecycle").
        let result = self
            .host
            .request_with_timeout(&body, cancel, deadline, |manifest, result| {
                (self.validate)(manifest, result)
            })
            .map_err(AdapterError::Request)?;
        (self.convert)(result, self.descriptor.id()).map_err(AdapterError::Convert)
    }

    fn shutdown(self) -> Result<Self::Diagnostics, Self::Error> {
        let Self { host, active, .. } = self;
        let diagnostics = host.shutdown().map_err(AdapterError::Shutdown)?;
        drop(active);
        Ok(diagnostics)
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "an adapter fixture mismatch is the test failure report"
)]
mod tests {
    use ix_trace_rs::trace;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use filament_driver::{
        build_linked_providers, ProcessProvider, ProcessProviderLimits, ProcessProviderRequest,
        ProcessProviderSession, ProviderItemResult, ProviderManifest, ProviderResults,
    };
    use filament_exact::Cancel;
    use fsl_foundation::BackendId;
    use fsl_route::{descriptor_from_manifest, BackendDescriptor, Candidate, ProviderOrigin};
    use serde::Deserialize;

    use super::{fixture_executable, HostProcessProvider};
    use crate::test_support::with_provider_request;

    #[derive(Debug, Deserialize)]
    struct Hello {
        identity: String,
        advertises: Vec<(Option<String>, Option<String>)>,
        #[serde(default)]
        domains: Option<Vec<String>>,
    }

    fn admit_hello(
        manifest: &Hello,
        origin: ProviderOrigin,
    ) -> Result<(BackendDescriptor, ProviderManifest), String> {
        let identity =
            BackendId::from_wire(&manifest.identity).map_err(|error| error.to_string())?;
        let descriptor = descriptor_from_manifest(
            Candidate::new(identity),
            origin,
            fsl_route::ProviderParty::FirstParty,
            manifest
                .advertises
                .iter()
                .map(|(kind, mode)| (kind.as_deref(), mode.as_deref())),
            fsl_route::ManifestMembers {
                domains: manifest
                    .domains
                    .as_deref()
                    .map(|domains| domains.iter().map(String::as_str).collect::<Vec<_>>())
                    .as_deref(),
                ..fsl_route::ManifestMembers::default()
            },
        )
        .map_err(|error| format!("{error:?}"))?;
        let retained = ProviderManifest {
            identity: manifest.identity.clone(),
            advertises: manifest.advertises.clone(),
            domains: manifest.domains.clone(),
            bounds: None,
            fairness_kinds: None,
            wire: None,
        };
        Ok((descriptor, retained))
    }

    fn fixture_arguments(kind: &str) -> [std::ffi::OsString; 1] {
        [kind.into()]
    }

    fn limits() -> ProcessProviderLimits {
        ProcessProviderLimits {
            max_frame_bytes: 4096,
            max_total_bytes: 16_384,
            max_stderr_bytes: 1024,
            max_memory_bytes: 4_294_967_296,
            memory_limit_requested: false,
            max_cpu_ms: 600_000,
            cancellation_grace: Duration::from_millis(500),
        }
    }

    /// Trace: FR-005-AC-6.
    #[test]
    fn host_adapter_returns_admitted_descriptor_and_shutdown_diagnostics() {
        let conversion_called = Arc::new(AtomicBool::new(false));
        let converted = Arc::clone(&conversion_called);
        let admissions = Arc::new(AtomicUsize::new(0));
        let admission_count = Arc::clone(&admissions);
        let provider = HostProcessProvider::<
            Hello,
            serde_json::Value,
            serde_json::Value,
            serde_json::Value,
            String,
            String,
            _,
            _,
            _,
            _,
            _,
            _,
        >::new(
            crate::signals::SignalContext::default(),
            move |manifest: &Hello| {
                admission_count.fetch_add(1, Ordering::Relaxed);
                admit_hello(manifest, ProviderOrigin::Process)
            },
            |request: ProcessProviderRequest<'_>| {
                assert!(!request.request.package().bytes().is_empty());
                assert_eq!(request.request.deadline_ms(), 600_000);
                assert!(!request.manifest.is_empty());
                Ok(serde_json::json!({
                    "items": request.request.items().iter().map(|item| item.index().get()).collect::<Vec<_>>()
                }))
            },
            |manifest: &Hello, result: &serde_json::Value| {
                if result["identity"] == manifest.identity {
                    Ok(())
                } else {
                    Err("result identity differs from admitted hello".to_owned())
                }
            },
            move |result: serde_json::Value, _: &BackendId| {
                converted.store(result["items"].as_array().is_some(), Ordering::Release);
                let identity = result["identity"]
                    .as_str()
                    .expect("echo fixture returns an identity")
                    .to_owned();
                Ok(ProviderResults::<String, String> {
                    items: vec![ProviderItemResult {
                        request_index: 23,
                        backend: filament_driver::Candidate::new(BackendId::new(identity.clone())),
                        result: Ok(identity),
                    }],
                })
            },
        );
        let cancel = Cancel::new();
        let arguments = fixture_arguments("echo");
        let mut session = provider
            .start(&fixture_executable(), &arguments, limits(), &cancel)
            .expect("host starts and admits hello");
        assert_eq!(session.descriptor().origin(), ProviderOrigin::Process);
        assert_eq!(session.descriptor().id().as_str(), "agent-ix/provider/test");
        assert_eq!(admissions.load(Ordering::Relaxed), 1);

        let mut linked = build_linked_providers(&[]).expect("empty linked registry builds");
        linked
            .register_admitted([(session.descriptor().clone(), session.manifest().clone())])
            .expect("caller-admitted Process descriptor joins same registry");
        assert_eq!(
            linked
                .registry()
                .descriptors()
                .next()
                .expect("one descriptor registered")
                .origin(),
            ProviderOrigin::Process
        );

        let manifest = linked.manifest_snapshot();
        let (session, results) = with_provider_request(move |request| {
            let results = session.invoke(ProcessProviderRequest {
                request,
                manifest: &manifest,
                cancel: &cancel,
            });
            (session, results)
        });
        let results = results.expect("host returns typed result");
        assert!(conversion_called.load(Ordering::Acquire));
        assert_eq!(results.items.len(), 1);
        assert_eq!(results.items[0].request_index, 23);
        assert_eq!(
            results.items[0].backend.id().as_str(),
            "agent-ix/provider/test"
        );
        assert_eq!(
            results.items[0].result.as_deref(),
            Ok("agent-ix/provider/test")
        );
        let finished = session.shutdown().expect("host shuts down cleanly");
        assert_eq!(finished.manifest.identity, "agent-ix/provider/test");
        assert_eq!(finished.stderr, b"opaque provider diagnostic\n");
        assert!(!finished.stderr_truncated);
    }

    /// Trace: FR-005-AC-5, FR-005-AC-12, FR-005-AC-13, FR-005-AC-14, FR-005-AC-15.
    #[trace("FR-005-AC-12", "FR-005-AC-13", "FR-005-AC-14", "FR-005-AC-15")]
    #[test]
    fn fr331_hello_is_admitted_once_and_retained_for_registry_snapshot() {
        use crate::backend_provider::{ManifestAdmissionError, ManifestStage};

        let admissions = Arc::new(AtomicUsize::new(0));
        let admission_count = Arc::clone(&admissions);
        let provider = HostProcessProvider::<
            ManifestStage,
            serde_json::Value,
            serde_json::Value,
            serde_json::Value,
            ManifestAdmissionError,
            String,
            _,
            _,
            _,
            _,
            _,
            _,
        >::new(
            crate::signals::SignalContext::default(),
            move |manifest: &ManifestStage| {
                admission_count.fetch_add(1, Ordering::Relaxed);
                manifest
                    .admit_process(limits().max_frame_bytes)
                    .map(|admitted| (admitted.descriptor().clone(), admitted.manifest().clone()))
            },
            |_: ProcessProviderRequest<'_>| Ok(serde_json::json!({"items": []})),
            |manifest: &ManifestStage, result: &serde_json::Value| {
                if result["identity"] == manifest.manifest[0]["backend"] {
                    Ok(())
                } else {
                    Err("result identity differs from admitted hello".to_owned())
                }
            },
            |_, _: &BackendId| Ok(ProviderResults::<serde_json::Value, String>::default()),
        );
        let cancel = Cancel::new();
        let arguments = fixture_arguments("fr331");
        let mut session = provider
            .start(&fixture_executable(), &arguments, limits(), &cancel)
            .expect("typed FR-331 hello is admitted");
        assert_eq!(admissions.load(Ordering::Relaxed), 1);
        assert_eq!(session.descriptor().origin(), ProviderOrigin::Process);
        assert_eq!(
            session.descriptor().id().as_str(),
            "agent-ix/provider/fr331-fixture"
        );

        let mut linked = build_linked_providers(&[]).expect("one registry builds");
        linked
            .register_admitted([(session.descriptor().clone(), session.manifest().clone())])
            .expect("no second admission is performed");
        assert_eq!(
            linked
                .registry()
                .descriptors()
                .next()
                .expect("one process descriptor is registered")
                .origin(),
            ProviderOrigin::Process
        );
        let manifest = linked.manifest_snapshot();
        assert_eq!(manifest.len(), 1);
        let retained_wire = manifest[0]
            .wire
            .as_deref()
            .expect("retained hello descriptor has canonical bytes");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(retained_wire)
                .expect("retained bytes are valid JSON"),
            serde_json::json!({
                "backend": "agent-ix/provider/fr331-fixture",
                "advertises": [{"kind": "operation-contract", "mode": "bounded"}],
                "domains": ["integer"],
                "bounds": {"max_states": 8}
            })
        );

        let (session, invoked) = with_provider_request(move |request| {
            let invoked = session.invoke(ProcessProviderRequest {
                request,
                manifest: &manifest,
                cancel: &cancel,
            });
            (session, invoked)
        });
        invoked.expect("fixture responds to request");
        let finished = session.shutdown().expect("session ends cleanly");
        assert_eq!(finished.manifest.manifest.len(), 1);
        assert_eq!(finished.manifest.manifest[0]["domains"][0], "integer");
        assert_eq!(finished.manifest.manifest[0]["bounds"]["max_states"], 8);
    }

    #[test]
    fn adapter_preserves_result_validation_rejection() {
        use filament_plugin_host::PluginError;

        let provider = HostProcessProvider::<
            Hello,
            serde_json::Value,
            serde_json::Value,
            serde_json::Value,
            String,
            String,
            _,
            _,
            _,
            _,
            _,
            _,
        >::new(
            crate::signals::SignalContext::default(),
            |manifest: &Hello| admit_hello(manifest, ProviderOrigin::Process),
            |_: ProcessProviderRequest<'_>| Ok(serde_json::json!({"items": []})),
            |manifest: &Hello, result: &serde_json::Value| {
                if result["identity"] == manifest.identity {
                    Ok(())
                } else {
                    Err("result identity differs from admitted hello".to_owned())
                }
            },
            |_: serde_json::Value, _: &BackendId| {
                Ok(ProviderResults::<serde_json::Value, String>::default())
            },
        );
        let cancel = Cancel::new();
        let arguments = fixture_arguments("wrong-result");
        let mut session = provider
            .start(&fixture_executable(), &arguments, limits(), &cancel)
            .expect("fixture hello is admitted");
        let error = with_provider_request(move |request| {
            session.invoke(ProcessProviderRequest {
                request,
                manifest: &[],
                cancel: &cancel,
            })
        });
        let rejected = match error {
            Err(super::AdapterError::Request(PluginError::ResultValidation(_))) => true,
            Err(super::AdapterError::Request(PluginError::WithDiagnostics { cause, .. })) => {
                matches!(*cause, PluginError::ResultValidation(_))
            }
            _ => false,
        };
        assert!(
            rejected,
            "adapter preserves typed result validation refusal"
        );
    }

    /// FSL recognizes this wire cause but has no plugin terminal mapping
    /// for it; retaining the provider carrier must not replace its data.
    #[trace("FR-006-AC-15")]
    #[test]
    fn an_unmapped_plugin_cause_remains_in_the_typed_result() {
        let items = [serde_json::json!({
            "request_index": 7,
            "kind": "value-validity"
        })];
        let response = fsl_test_provider::outcome::outcome(
            "agent-ix/provider/unmapped",
            &items,
            "cause-certificate-rejected",
        );
        let cause = response["results"][0]["cause"].clone();
        assert!(matches!(
            fsl_replay::read_plugin_inconclusive_cause(&cause),
            Ok(Err(fsl_replay::PluginResultRefusal::Unsupported { .. }))
        ));
        let backend = BackendId::new("agent-ix/provider/unmapped");
        let retained = super::convert_fr331_response(response.clone(), &backend).unwrap();
        let [item] = retained.items.as_slice() else {
            panic!("one routed item");
        };
        assert_eq!(item.request_index, 7);
        assert_eq!(item.backend.id().as_str(), "agent-ix/provider/unmapped");
        let outcome = item.result.as_ref().expect("a typed provider result");
        assert!(matches!(
            &outcome.item,
            super::ProcessProviderItemOutcome::Result {
                capability_kind,
                kind: super::Fr331ResultKind::Inconclusive
            } if capability_kind == "value-validity"
        ));
        assert_eq!(*outcome.response, response);
    }

    #[test]
    fn caller_admission_rejects_linked_origin_descriptor() {
        use filament_plugin_host::PluginError;

        let provider = HostProcessProvider::<
            Hello,
            serde_json::Value,
            serde_json::Value,
            serde_json::Value,
            String,
            String,
            _,
            _,
            _,
            _,
            _,
            _,
        >::new(
            crate::signals::SignalContext::default(),
            |manifest: &Hello| admit_hello(manifest, ProviderOrigin::Linked),
            |_: ProcessProviderRequest<'_>| Ok(serde_json::json!({})),
            |_: &Hello, _: &serde_json::Value| Ok::<(), String>(()),
            |_: serde_json::Value, _: &BackendId| {
                Ok(ProviderResults::<serde_json::Value, String>::default())
            },
        );
        let arguments = fixture_arguments("echo");
        let error = provider.start(&fixture_executable(), &arguments, limits(), &Cancel::new());
        let refused_for_origin = match error {
            Err(super::AdapterError::Start(PluginError::ManifestAdmission(
                super::AdmissionFailure::WrongOrigin,
            ))) => true,
            Err(super::AdapterError::Start(PluginError::WithDiagnostics { cause, .. })) => {
                matches!(
                    *cause,
                    PluginError::ManifestAdmission(super::AdmissionFailure::WrongOrigin)
                )
            }
            _ => false,
        };
        assert!(refused_for_origin, "linked-origin hello is rejected");
    }

    #[trace("TC-028", "FR-006-AC-37", "FSpec-FR-331-AC-104")]
    #[test]
    fn managed_readers_refuse_cross_check_tool_even_for_smt() {
        use serde_json::json;

        let backend = BackendId::new("smt");
        let manifest = crate::backend_provider::ManifestStage {
            contract_version: "filament.backend-provider/v1".to_owned(),
            capability_vocabulary: Some("filament.capability-kind/v1".to_owned()),
            manifest: vec![Arc::new(json!({"backend": "smt"}))],
        };
        let items = [json!({"request_index":7,"kind":"value-validity"})];
        let allowed = fsl_test_provider::outcome::outcome("smt", &items, "proved");
        super::validate_fr331_response(&manifest, &allowed).expect("ordinary process accounting");
        let retained = super::convert_fr331_response(allowed, &backend)
            .expect("ordinary process accounting is retained");
        assert_eq!(retained.items[0].request_index, 7);

        let claimed = fsl_test_provider::outcome::outcome("smt", &items, "cross-check-tool");
        let validation = super::validate_fr331_response(&manifest, &claimed)
            .expect_err("a process response cannot claim alternate launch evidence");
        let conversion = super::convert_fr331_response(claimed, &backend)
            .err()
            .expect("conversion enforces the same process origin");
        for refusal in [validation, conversion] {
            assert!(
                refusal.contains("/accounting/0/cross_check_tool:"),
                "{refusal}"
            );
        }
    }

    /// Each result the provider gets wrong is named in user terms: the
    /// request index, the backend, the list and member at fault. No message
    /// holds a requirement id.
    #[trace("FR-006-AC-31")]
    #[test]
    fn provider_result_messages_name_the_request_not_the_requirement() {
        use serde_json::json;

        use crate::backend_provider::ManifestStage;

        let hello = |descriptor: serde_json::Value| ManifestStage {
            contract_version: "filament.backend-provider/v1".to_owned(),
            capability_vocabulary: Some("filament.capability-kind/v1".to_owned()),
            manifest: vec![Arc::new(descriptor)],
        };
        let admitted = hello(json!({"backend": "fsl.test"}));
        let outcome = || {
            fsl_test_provider::outcome::outcome(
                "fsl.test",
                &[json!({"request_index":0,"kind":"value-validity"})],
                "proved",
            )
        };
        let refused = |manifest: &ManifestStage, response: serde_json::Value| {
            super::validate_fr331_response(manifest, &response)
                .expect_err("the response is refused")
        };
        let cases = [
            (
                refused(&hello(json!({})), outcome()),
                "the provider's admitted hello names no backend",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    value["results"][0]["backend"] = json!("fsl.other");
                    value
                }),
                "the provider's answer to request 0 names backend `fsl.other`, \
                 but the provider registered as `fsl.test`",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    let duplicate = value["results"][0].clone();
                    value["results"].as_array_mut().unwrap().push(duplicate);
                    value
                }),
                "the provider answered request 0 more than once",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    value["contract_version"] = json!("v0");
                    value
                }),
                "contract_version",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    value.as_object_mut().unwrap().remove("dispositions");
                    value
                }),
                "dispositions",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    value["results"][0]
                        .as_object_mut()
                        .unwrap()
                        .remove("backend");
                    value
                }),
                "backend",
            ),
            (
                refused(&admitted, {
                    let mut value = outcome();
                    value["dispositions"][0]["backend"] = json!("fsl.test");
                    value
                }),
                "dispositions",
            ),
        ];
        for (message, expected) in cases {
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains("FR-"), "{message}");
        }
    }

    /// One mapping settles every host failure: the general and the hybrid
    /// process paths read the same table (FSpec FR-462 "Failures", "Lifecycle").
    #[trace(
        "FR-006-AC-30",
        "FR-006-AC-31",
        "FSpec-FR-305-AC-3",
        "FSpec-FR-462-AC-5"
    )]
    #[test]
    fn transport_outcome_is_one_table_for_every_host_failure() {
        use filament_plugin_host::{FrameError, PluginError};
        use fsl_replay_base::proof_result::ToolFailure;

        use super::{transport_outcome, TransportOutcome};

        type Error = PluginError<(), (), ()>;
        let cancel = Cancel::new();
        let failed = |cause| TransportOutcome::ToolFailure(cause);
        assert_eq!(
            transport_outcome(&Error::TimedOut, &cancel),
            TransportOutcome::TimedOut
        );
        assert_eq!(
            transport_outcome(
                &Error::Frame(FrameError::FrameTooLarge {
                    actual: 1_048_577,
                    maximum: 1_048_576
                }),
                &cancel
            ),
            failed(ToolFailure::FrameLength {
                limit: 1_048_576,
                value: 1_048_577
            })
        );
        assert_eq!(
            transport_outcome(
                &Error::Frame(FrameError::RunTooLarge {
                    actual: 2_097_153,
                    maximum: 2_097_152
                }),
                &cancel
            ),
            failed(ToolFailure::TotalBytes {
                limit: 2_097_152,
                value: 2_097_153
            })
        );
        assert_eq!(
            transport_outcome(&Error::Frame(FrameError::NonCanonical), &cancel),
            failed(ToolFailure::NoncanonicalFrame)
        );
        assert_eq!(
            transport_outcome(&Error::ResultValidation(()), &cancel),
            failed(ToolFailure::MalformedBody)
        );
        assert_eq!(
            transport_outcome(&Error::MissingFrame, &cancel),
            failed(ToolFailure::MissingTerminalRecord)
        );
        cancel.cancel(filament_exact::CancelCause::Requested);
        assert!(matches!(
            transport_outcome(&Error::TimedOut, &cancel),
            TransportOutcome::Cancelled { .. }
        ));
    }

    /// A host that reports a cancellation the run's handle has not recorded
    /// settles the item cancelled, never `failed` with a malformed frame, and
    /// the handle carries the cause afterwards.
    #[trace("FR-006-AC-30", "FR-006-AC-35")]
    #[test]
    fn host_reported_cancellation_is_recorded_and_never_a_malformed_frame() {
        use filament_plugin_host::PluginError;

        use super::{transport_outcome, TransportOutcome};

        type Error = PluginError<(), (), ()>;
        let cancel = Cancel::new();
        assert_eq!(
            transport_outcome(&Error::Cancelled, &cancel),
            TransportOutcome::Cancelled {
                source: filament_exact::CancelCause::Requested
            }
        );
        assert_eq!(cancel.cause(), Some(filament_exact::CancelCause::Requested));

        let deadline = Cancel::new();
        deadline.cancel(filament_exact::CancelCause::Deadline);
        assert_eq!(
            transport_outcome(&Error::Cancelled, &deadline),
            TransportOutcome::Cancelled {
                source: filament_exact::CancelCause::Deadline
            }
        );
    }
}
