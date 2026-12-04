// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canonical framing and wire types for ADR-029 PL-2 through PL-7.
//!
//! The crate owns the process-facing plugin boundary outside the checked core.
//! FR-331 bodies remain caller-typed; this crate does not define a second
//! provider schema or settlement vocabulary.

use process_wrap::std::{ChildWrapper, CommandWrap};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use filament_canonical::{to_vec, Limits};
use filament_exact::{Cancel, CancelCause};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// The sole protocol identity accepted by ADR-029 PL-4.
pub const PROTOCOL: &str = "filament.plugin-wire/v1";
const WORKER_CLEANUP_LIMIT: Duration = Duration::from_secs(1);

fn wrap_plugin_command(command: Command) -> CommandWrap {
    let mut command = CommandWrap::from(command);
    #[cfg(unix)]
    command.wrap(process_wrap::std::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::std::JobObject);
    command
}

fn provider_command(executable: &Path, limits: RunLimits) -> io::Result<Command> {
    #[cfg(unix)]
    {
        let host = std::env::current_exe()?;
        let directory = host.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "host executable has no directory")
        })?;
        let mut command = Command::new(launcher_path(directory));
        let memory_bytes = match MemoryEnforcement::current() {
            MemoryEnforcement::Enforced => limits.max_memory_bytes,
            MemoryEnforcement::NotEnforcedOnPlatform => 0,
        };
        command
            .arg(memory_bytes.to_string())
            .arg(limits.max_cpu_ms.to_string())
            .arg(executable);
        Ok(command)
    }
    #[cfg(not(unix))]
    {
        let _ = limits;
        Ok(Command::new(executable))
    }
}

#[cfg(unix)]
fn launcher_path(directory: &Path) -> PathBuf {
    let sibling = directory.join("fsl-plugin-launch");
    // Installed siblings take precedence, including in a directory named deps.
    if sibling.exists() {
        return sibling;
    }
    cargo_profile_directory(directory).map_or(sibling, |profile| profile.join("fsl-plugin-launch"))
}

/// The Cargo profile directory above `directory`, when `directory` holds a
/// Cargo test executable: `<profile>/deps` in the classic layout and
/// `<profile>/build/<package>/<hash>/out` in the per-package build-directory
/// layout. Directory names alone do not decide it: Cargo's `.cargo-lock` must
/// be in the profile directory and, for `out`, its `fingerprint` directory
/// beside `out`, so a host installed under such names never launches a binary
/// from outside its own directory.
#[cfg(unix)]
fn cargo_profile_directory(directory: &Path) -> Option<&Path> {
    let profile = match directory.file_name()?.to_str()? {
        "deps" => directory.parent()?,
        "out" => {
            let hash = directory.parent()?;
            let build = hash.parent()?.parent()?;
            if !hash.join("fingerprint").is_dir() || build.file_name()?.to_str()? != "build" {
                return None;
            }
            build.parent()?
        }
        _ => return None,
    };
    profile.join(".cargo-lock").is_file().then_some(profile)
}

/// Caller-controlled per-frame and per-run byte ceilings from ADR-029 PL-3.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameLimits {
    /// Maximum bytes in one canonical JSON frame, excluding its length word.
    pub max_frame_bytes: u64,
    /// Maximum aggregate length-prefixed bytes in one run.
    pub max_total_bytes: u64,
}

/// A shared aggregate byte budget for both directions of one plugin run.
#[derive(Debug)]
pub struct ByteBudget {
    maximum: u64,
    used: AtomicU64,
}

impl ByteBudget {
    /// Create a run-wide budget with the caller's total-byte ceiling.
    #[must_use]
    pub const fn new(maximum: u64) -> Self {
        Self {
            maximum,
            used: AtomicU64::new(0),
        }
    }

    fn reserve(&self, bytes: u64) -> Result<(), FrameError> {
        let mut used = self.used.load(Ordering::Relaxed);
        loop {
            let next = used.checked_add(bytes).ok_or(FrameError::TotalTooLarge)?;
            if next > self.maximum {
                return Err(FrameError::RunTooLarge {
                    actual: next,
                    maximum: self.maximum,
                });
            }
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::AcqRel, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(observed) => used = observed,
            }
        }
    }

    /// Aggregate length-prefixed bytes reserved by readers and writers.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Acquire)
    }
}

/// One of the six closed message kinds in ADR-029 PL-4.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Plugin's first message, containing its FR-331 manifest.
    Hello,
    /// Host's FR-331 routed request.
    Request,
    /// Plugin's FR-331 result.
    Result,
    /// Host's request cancellation message.
    Cancel,
    /// Host's empty orderly shutdown message.
    Shutdown,
    /// Plugin's typed failure message.
    Fault,
}

/// The closed PL-4 envelope. `body` is decoded only after protocol and kind
/// checks so callers can deserialize it into the FR-331 type for that kind.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    /// The sole accepted plugin wire identity.
    pub protocol: String,
    /// The host-assigned request or control-message identifier.
    pub id: u64,
    /// The PL-4 message kind.
    pub kind: Kind,
    /// The kind-specific body, kept opaque until validated by the caller.
    pub body: Value,
}

impl Envelope {
    /// Require the exact protocol identity before a body is interpreted.
    pub fn validate_protocol(&self) -> Result<(), FrameError> {
        if self.protocol == PROTOCOL {
            Ok(())
        } else {
            Err(FrameError::WrongProtocol(self.protocol.clone()))
        }
    }

    /// Deserialize a previously protocol-checked body to its kind's typed
    /// representation.
    pub fn decode_body<T: DeserializeOwned>(&self) -> Result<T, FrameError> {
        self.validate_protocol()?;
        Ok(serde_json::from_value(self.body.clone())?)
    }
}

/// A bounded reader for PL-3 length-prefixed JCS frames.
pub struct FrameReader<R> {
    reader: R,
    max_frame_bytes: u64,
    budget: Arc<ByteBudget>,
    consumed: u64,
}

impl<R: Read> FrameReader<R> {
    /// Read frames from `reader` under the caller's limits.
    #[must_use]
    pub fn new(reader: R, limits: FrameLimits) -> Self {
        Self {
            reader,
            max_frame_bytes: limits.max_frame_bytes,
            budget: Arc::new(ByteBudget::new(limits.max_total_bytes)),
            consumed: 0,
        }
    }

    /// Read frames with a budget shared with the run's writer.
    #[must_use]
    pub fn with_budget(reader: R, max_frame_bytes: u64, budget: Arc<ByteBudget>) -> Self {
        Self {
            reader,
            max_frame_bytes,
            budget,
            consumed: 0,
        }
    }

    /// Read and canonically decode the next frame; `None` is clean EOF before
    /// any byte of a new length word.
    pub fn read<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FrameError> {
        let mut prefix = [0_u8; 8];
        let mut read = 0;
        while read < prefix.len() {
            match self.reader.read(&mut prefix[read..]) {
                Ok(0) if read == 0 => return Ok(None),
                Ok(0) => return Err(FrameError::TruncatedLength),
                Ok(count) => read += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(FrameError::Io(error)),
            }
        }
        let length = u64::from_be_bytes(prefix);
        if length > self.max_frame_bytes {
            return Err(FrameError::FrameTooLarge {
                actual: length,
                maximum: self.max_frame_bytes,
            });
        }
        let frame_total = 8_u64.checked_add(length).ok_or(FrameError::TotalTooLarge)?;
        self.budget.reserve(frame_total)?;
        let consumed = self.consumed.saturating_add(frame_total);
        let length = usize::try_from(length).map_err(|_| FrameError::TotalTooLarge)?;
        let mut bytes = vec![0_u8; length];
        self.reader.read_exact(&mut bytes).map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                FrameError::TruncatedFrame
            } else {
                FrameError::Io(error)
            }
        })?;
        self.consumed = consumed;
        let value: Value = serde_json::from_slice(&bytes)?;
        let canonical = to_vec(&value, Limits::new(self.max_frame_bytes))?;
        if canonical != bytes {
            return Err(FrameError::NonCanonical);
        }
        Ok(Some(serde_json::from_value(value)?))
    }

    /// Number of length-prefixed bytes consumed so far.
    #[must_use]
    pub const fn consumed(&self) -> u64 {
        self.consumed
    }
}

/// A bounded writer for PL-3 length-prefixed JCS frames.
pub struct FrameWriter<W> {
    writer: W,
    max_frame_bytes: u64,
    budget: Arc<ByteBudget>,
    written: u64,
}

struct WriterMessage {
    frame: Envelope,
    completion: mpsc::Sender<Result<(), FrameError>>,
}

fn spawn_writer<W: Write + Send + 'static>(
    writer: W,
    max_frame_bytes: u64,
    budget: Arc<ByteBudget>,
) -> io::Result<(mpsc::Sender<WriterMessage>, thread::JoinHandle<()>)> {
    let (sender, receiver) = mpsc::channel::<WriterMessage>();
    let thread = thread::Builder::new()
        .name("filament-plugin-stdin".to_owned())
        .spawn(move || {
            let mut writer = FrameWriter::with_budget(writer, max_frame_bytes, budget);
            while let Ok(message) = receiver.recv() {
                let result = writer.write(&message.frame);
                let failed = result.is_err();
                let _ = message.completion.send(result);
                if failed {
                    break;
                }
            }
        })?;
    Ok((sender, thread))
}

impl<W: Write> FrameWriter<W> {
    /// Write frames to `writer` under the caller's limits.
    #[must_use]
    pub fn new(writer: W, limits: FrameLimits) -> Self {
        Self {
            writer,
            max_frame_bytes: limits.max_frame_bytes,
            budget: Arc::new(ByteBudget::new(limits.max_total_bytes)),
            written: 0,
        }
    }

    /// Write frames with a budget shared with the run's reader.
    #[must_use]
    pub fn with_budget(writer: W, max_frame_bytes: u64, budget: Arc<ByteBudget>) -> Self {
        Self {
            writer,
            max_frame_bytes,
            budget,
            written: 0,
        }
    }

    /// Canonically encode and write one length-prefixed frame.
    pub fn write<T: Serialize>(&mut self, frame: &T) -> Result<(), FrameError> {
        let value = serde_json::to_value(frame)?;
        let bytes = to_vec(&value, Limits::new(self.max_frame_bytes))?;
        let length = u64::try_from(bytes.len()).map_err(|_| FrameError::TotalTooLarge)?;
        if length > self.max_frame_bytes {
            return Err(FrameError::FrameTooLarge {
                actual: length,
                maximum: self.max_frame_bytes,
            });
        }
        let frame_total = 8_u64.checked_add(length).ok_or(FrameError::TotalTooLarge)?;
        self.budget.reserve(frame_total)?;
        let written = self.written.saturating_add(frame_total);
        self.writer.write_all(&length.to_be_bytes())?;
        self.writer.write_all(&bytes)?;
        self.writer.flush()?;
        self.written = written;
        Ok(())
    }

    /// Number of length-prefixed bytes written so far.
    #[must_use]
    pub const fn written(&self) -> u64 {
        self.written
    }
}

/// Framing and cancellation limits for one child-process run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RunLimits {
    /// Per-frame and aggregate stdin/stdout byte limits.
    pub frames: FrameLimits,
    /// Maximum standard-error bytes retained for display.
    pub max_stderr_bytes: u64,
    /// Maximum provider address space and data segment, in bytes, on Linux.
    pub max_memory_bytes: u64,
    /// Whether the caller explicitly selected its memory ceiling. Unsupported
    /// platforms refuse this choice rather than silently dropping it.
    pub memory_limit_requested: bool,
    /// Maximum provider CPU time, rounded up to whole seconds on Unix.
    pub max_cpu_ms: u64,
    /// Grace period for a plugin to settle open items after cancellation.
    pub cancellation_grace: Duration,
}

/// Whether this host applies a provider process memory ceiling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryEnforcement {
    /// The Linux address-space and data-segment limits are applied before exec.
    Enforced,
    /// This host has no verified memory-limit mechanism for the platform.
    NotEnforcedOnPlatform,
}

impl MemoryEnforcement {
    const fn current() -> Self {
        if cfg!(target_os = "linux") {
            Self::Enforced
        } else {
            Self::NotEnforcedOnPlatform
        }
    }
}

/// Inputs to a hello-first plugin session. No provider request is required to
/// start the process or admit its manifest.
pub struct SessionStart<'a> {
    /// The exact executable path selected by the caller.
    pub executable: &'a Path,
    /// Caller-supplied argument vector, passed without shell interpretation.
    pub arguments: &'a [std::ffi::OsString],
    /// Session, frame, cancellation and process-tree cleanup limits.
    pub limits: RunLimits,
    /// Caller-owned cancellation handle used while awaiting the hello.
    pub cancel: &'a Cancel,
}

/// A completed plugin session, including the admitted manifest and bounded
/// process diagnostics.
#[derive(Debug)]
pub struct SessionFinished<M> {
    /// The manifest admitted before any request was sent.
    pub manifest: M,
    /// Bounded opaque stderr captured for the full session.
    pub stderr: Vec<u8>,
    /// Whether stderr exceeded the configured retention limit.
    pub stderr_truncated: bool,
    /// Whether the host enforced the configured memory ceiling.
    pub memory_enforcement: MemoryEnforcement,
}

/// A hello-admitted process session that accepts zero or more sequential
/// provider requests before shutdown (FSL ADR-029 PL-6).
pub struct PluginSession<M, F, A> {
    child: Option<Box<dyn ChildWrapper>>,
    manifest: Option<M>,
    writer: Option<mpsc::Sender<WriterMessage>>,
    writer_thread: Option<thread::JoinHandle<()>>,
    receiver: Receiver<Result<Option<Envelope>, FrameError>>,
    reader_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<io::Result<CapturedStderr>>>,
    process_tree: ProcessTree,
    limits: RunLimits,
    next_id: u64,
    #[cfg(test)]
    request_write_started: bool,
    _types: std::marker::PhantomData<(F, A)>,
}

impl<M, F, A> PluginSession<M, F, A>
where
    M: DeserializeOwned,
    F: DeserializeOwned,
{
    /// Start an explicit-path plugin, validate and admit its first hello, and
    /// return a session ready for zero or more requests.
    pub fn start(
        start: SessionStart<'_>,
        admit_manifest: impl FnOnce(&M) -> Result<(), A>,
    ) -> Result<Self, PluginError<A, std::convert::Infallible, F>> {
        if !has_directory_component(start.executable) || is_shell_script(start.executable) {
            if is_shell_script(start.executable) {
                return Err(PluginError::ShellScriptExecutable(
                    start.executable.to_path_buf(),
                ));
            }
            return Err(PluginError::BareExecutableName(
                start.executable.to_path_buf(),
            ));
        }
        if let Some(cause) = start.cancel.cause() {
            return Err(cancel_error(cause));
        }
        if start.limits.memory_limit_requested
            && MemoryEnforcement::current() == MemoryEnforcement::NotEnforcedOnPlatform
        {
            return Err(PluginError::UnsupportedPlatform {
                limit: "max_memory_bytes",
                platform: std::env::consts::OS,
            });
        }
        let mut command = provider_command(start.executable, start.limits)
            .map_err(|error| PluginError::from_spawn(start.executable, error))?;
        command
            .args(start.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut command = wrap_plugin_command(command);
        let mut child = command
            .spawn()
            .map_err(|error| PluginError::from_spawn(start.executable, error))?;
        let mut process_tree = ProcessTree::new(child.as_ref());
        let Some(stdin) = child.stdin().take() else {
            let _ = process_tree.terminate_tree(child.as_mut());
            return Err(PluginError::MissingPipe("stdin"));
        };
        let Some(stdout) = child.stdout().take() else {
            let _ = process_tree.terminate_tree(child.as_mut());
            return Err(PluginError::MissingPipe("stdout"));
        };
        let Some(stderr) = child.stderr().take() else {
            let _ = process_tree.terminate_tree(child.as_mut());
            return Err(PluginError::MissingPipe("stderr"));
        };

        let byte_budget = Arc::new(ByteBudget::new(start.limits.frames.max_total_bytes));
        let (writer, writer_thread) = match spawn_writer(
            stdin,
            start.limits.frames.max_frame_bytes,
            Arc::clone(&byte_budget),
        ) {
            Ok(workers) => workers,
            Err(error) => {
                process_tree.terminate_tree(child.as_mut());
                return Err(PluginError::WorkerSpawn {
                    worker: "stdin writer",
                    source: error,
                });
            }
        };
        let (sender, receiver) = mpsc::channel::<Result<Option<Envelope>, FrameError>>();
        let reader_thread = match thread::Builder::new()
            .name("filament-plugin-stdout".to_owned())
            .spawn(move || {
                let mut reader = FrameReader::with_budget(
                    stdout,
                    start.limits.frames.max_frame_bytes,
                    byte_budget,
                );
                loop {
                    let event = match reader.read::<Envelope>() {
                        Ok(Some(frame)) => Some(Ok(Some(frame))),
                        Ok(None) => Some(Ok(None)),
                        Err(error) => Some(Err(error)),
                    };
                    let Some(event) = event else { break };
                    let terminal = !matches!(event, Ok(Some(_)));
                    if sender.send(event).is_err() || terminal {
                        break;
                    }
                }
            }) {
            Ok(handle) => handle,
            Err(error) => {
                drop(writer);
                process_tree.terminate_tree(child.as_mut());
                if join_thread_within(&writer_thread, WORKER_CLEANUP_LIMIT) {
                    let _ = writer_thread.join();
                }
                return Err(PluginError::WorkerSpawn {
                    worker: "stdout reader",
                    source: error,
                });
            }
        };
        let stderr_limit = start.limits.max_stderr_bytes;
        let stderr_thread = match thread::Builder::new()
            .name("filament-plugin-stderr".to_owned())
            .spawn(move || capture_stderr(stderr, stderr_limit))
        {
            Ok(handle) => handle,
            Err(error) => {
                drop(writer);
                process_tree.terminate_tree(child.as_mut());
                if join_thread_within(&reader_thread, WORKER_CLEANUP_LIMIT) {
                    let _ = reader_thread.join();
                }
                if join_thread_within(&writer_thread, WORKER_CLEANUP_LIMIT) {
                    let _ = writer_thread.join();
                }
                return Err(PluginError::WorkerSpawn {
                    worker: "stderr capture",
                    source: error,
                });
            }
        };
        let mut session = Self {
            child: Some(child),
            manifest: None,
            writer: Some(writer),
            writer_thread: Some(writer_thread),
            receiver,
            reader_thread: Some(reader_thread),
            stderr_thread: Some(stderr_thread),
            process_tree,
            limits: start.limits,
            next_id: 1,
            #[cfg(test)]
            request_write_started: false,
            _types: std::marker::PhantomData,
        };

        let hello = (|| {
            let child = session
                .child
                .as_mut()
                .ok_or(PluginError::MissingPipe("child"))?;
            let envelope = next_frame(
                &session.receiver,
                child.as_mut(),
                start.cancel,
                session.limits.cancellation_grace,
            )?;
            if envelope.kind == Kind::Fault {
                return Err(PluginError::Fault(envelope.decode_body::<F>()?));
            }
            expect_kind(&envelope, Kind::Hello)?;
            let manifest = envelope.decode_body::<M>()?;
            admit_manifest(&manifest).map_err(PluginError::ManifestAdmission)?;
            Ok(manifest)
        })();
        match hello {
            Ok(manifest) => {
                session.manifest = Some(manifest);
                Ok(session)
            }
            Err(cause) => Err(session.abort(cause)),
        }
    }

    /// The manifest admitted during `start`.
    #[must_use]
    pub fn manifest(&self) -> Option<&M> {
        self.manifest.as_ref()
    }

    /// Whether this provider session is protected by a host memory ceiling.
    #[must_use]
    pub const fn memory_enforcement(&self) -> MemoryEnforcement {
        MemoryEnforcement::current()
    }

    /// Send one request on the admitted process session and return its
    /// validated result. The same session accepts subsequent requests.
    pub fn request<Q, R, V>(
        &mut self,
        body: &Q,
        cancel: &Cancel,
        validate_result: impl FnOnce(&M, &R) -> Result<(), V>,
    ) -> Result<R, PluginError<A, V, F>>
    where
        Q: Serialize,
        R: DeserializeOwned,
    {
        if self.child.is_none() {
            return Err(PluginError::SessionClosed);
        }
        let result = (|| {
            if let Some(cause) = cancel.cause() {
                return Err(cancel_error(cause));
            }
            let request_id = self.next_id;
            self.next_id = self
                .next_id
                .checked_add(1)
                .ok_or(PluginError::RequestIdsExhausted)?;
            let request_body = serde_json::to_value(body).map_err(PluginError::Json)?;
            let writer = self.writer.as_ref().ok_or(PluginError::WriterThread)?;
            let child = self
                .child
                .as_mut()
                .ok_or(PluginError::MissingPipe("child"))?;
            #[cfg(test)]
            {
                self.request_write_started = true;
            }
            write_frame_cancellable(
                writer,
                Envelope {
                    protocol: PROTOCOL.to_owned(),
                    id: request_id,
                    kind: Kind::Request,
                    body: request_body,
                },
                cancel,
                child.as_mut(),
                self.limits.cancellation_grace,
            )?;
            let frame = match next_frame(
                &self.receiver,
                self.child
                    .as_mut()
                    .map(Box::as_mut)
                    .ok_or(PluginError::MissingPipe("child"))?,
                cancel,
                self.limits.cancellation_grace,
            ) {
                Ok(frame) => frame,
                Err(PluginError::Cancelled) => {
                    let writer = self.writer.as_ref().ok_or(PluginError::WriterThread)?;
                    write_frame_control(
                        writer,
                        Envelope {
                            protocol: PROTOCOL.to_owned(),
                            id: request_id,
                            kind: Kind::Cancel,
                            body: serde_json::json!({"id": request_id}),
                        },
                        self.limits.cancellation_grace,
                    )?;
                    let frame = match next_frame_with_grace::<A, V, F>(
                        &self.receiver,
                        self.child
                            .as_mut()
                            .map(Box::as_mut)
                            .ok_or(PluginError::MissingPipe("child"))?,
                        self.limits.cancellation_grace,
                    ) {
                        Ok(frame) => frame,
                        Err(PluginError::GraceExpired) => {
                            return Err(cancel_error(
                                cancel.cause().unwrap_or(CancelCause::Requested),
                            ));
                        }
                        Err(error) => return Err(error),
                    };
                    frame
                }
                Err(error) => return Err(error),
            };
            expect_request_id(&frame, request_id)?;
            if frame.kind == Kind::Fault {
                return Err(PluginError::Fault(frame.decode_body::<F>()?));
            }
            expect_kind(&frame, Kind::Result)?;
            let typed = frame.decode_body::<R>()?;
            let manifest = self.manifest.as_ref().ok_or(PluginError::MissingManifest)?;
            validate_result(manifest, &typed).map_err(PluginError::ResultValidation)?;
            let child = self
                .child
                .as_mut()
                .map(Box::as_mut)
                .ok_or(PluginError::MissingPipe("child"))?;
            let status = child.try_wait().map_err(PluginError::Wait)?;
            if let Some(status) = status {
                if !status.success() {
                    return Err(PluginError::Exited(status));
                }
            }
            Ok(typed)
        })();
        match result {
            Ok(result) => Ok(result),
            Err(cause) => Err(self.abort(cause)),
        }
    }

    /// Exchange under a per-request timeout while preserving the parent's
    /// cancellation handle. Late successful replies are rejected after the
    /// blocking wait, and every stopped exchange uses the session's cleanup.
    pub fn request_with_timeout<Q, R, V>(
        &mut self,
        body: &Q,
        cancel: &Cancel,
        timeout: Duration,
        validate_result: impl FnOnce(&M, &R) -> Result<(), V>,
    ) -> Result<R, PluginError<A, V, F>>
    where
        Q: Serialize,
        R: DeserializeOwned,
    {
        let started = Instant::now();
        let exchange_cancel = Cancel::new();
        thread::scope(|scope| {
            let (done, finished) = mpsc::channel::<()>();
            // This private token wakes the existing cancellation/grace path.
            // The real parent source and provider timeout remain separate.
            let timer_cancel = exchange_cancel.clone();
            let timer = thread::Builder::new()
                .name("filament-plugin-deadline".to_owned())
                .spawn_scoped(scope, move || loop {
                    if cancel.cause().is_some() {
                        timer_cancel.cancel(CancelCause::Requested);
                        break;
                    }
                    let elapsed = started.elapsed();
                    if elapsed >= timeout {
                        timer_cancel.cancel(CancelCause::Requested);
                        break;
                    }
                    match finished.recv_timeout((timeout - elapsed).min(Duration::from_millis(5))) {
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                })
                .map_err(|source| PluginError::WorkerSpawn {
                    worker: "request timer",
                    source,
                })?;
            let result = self.request(body, &exchange_cancel, validate_result);
            let _ = done.send(());
            timer
                .join()
                .map_err(|_| self.abort(PluginError::TimerThread))?;
            // Read both conditions after every wait and before accepting bytes.
            // A parent stop retains its actual source, ahead of this timeout.
            let stopped = cancel
                .cause()
                .map(cancel_error)
                .or_else(|| (started.elapsed() >= timeout).then_some(PluginError::TimedOut));
            match (result, stopped) {
                (Ok(_), Some(cause)) => Err(self.abort(cause)),
                (Err(error), Some(cause))
                    if matches!(
                        error.primary_cause(),
                        PluginError::Cancelled | PluginError::TimedOut
                    ) =>
                {
                    Err(error.replace_primary_cause(cause))
                }
                (result, _) => result,
            }
        })
    }

    /// Send shutdown, wait for the process to exit, and return session
    /// diagnostics. A session with zero requests may be shut down normally.
    pub fn shutdown(
        mut self,
    ) -> Result<SessionFinished<M>, PluginError<A, std::convert::Infallible, F>> {
        let result = (|| {
            let id = self.next_id.saturating_sub(1);
            let writer = self.writer.as_ref().ok_or(PluginError::WriterThread)?;
            send_shutdown(writer, id, self.limits.cancellation_grace)?;
            self.writer.take();
            let writer_thread = self.writer_thread.take().ok_or(PluginError::WriterThread)?;
            if !join_thread_within(&writer_thread, self.limits.cancellation_grace) {
                return Err(PluginError::WorkerJoinTimeout("writer"));
            }
            writer_thread
                .join()
                .map_err(|_| PluginError::WriterThread)?;
            let child = self
                .child
                .as_mut()
                .map(Box::as_mut)
                .ok_or(PluginError::MissingPipe("child"))?;
            wait_for_exit(&self.receiver, child, self.limits.cancellation_grace)?;
            let (stderr, stderr_truncated) = join_stderr(
                self.stderr_thread
                    .take()
                    .ok_or(PluginError::CaptureThread)?,
                self.limits.cancellation_grace,
            )?;
            join_reader(
                self.reader_thread.take().ok_or(PluginError::ReaderThread)?,
                self.limits.cancellation_grace,
            )?;
            if let Some(child) = self.child.as_mut() {
                if !self.process_tree.terminate_tree(child.as_mut()) {
                    return Err(PluginError::ProcessTreeCleanupTimeout);
                }
            }
            self.child.take();
            Ok(SessionFinished {
                manifest: self.manifest.take().ok_or(PluginError::MissingManifest)?,
                stderr,
                stderr_truncated,
                memory_enforcement: self.memory_enforcement(),
            })
        })();
        match result {
            Ok(finished) => Ok(finished),
            Err(cause) => Err(self.abort(cause)),
        }
    }

    fn abort<V>(&mut self, cause: PluginError<A, V, F>) -> PluginError<A, V, F> {
        let cleanup_until = Instant::now()
            .checked_add(WORKER_CLEANUP_LIMIT)
            .unwrap_or_else(Instant::now);
        let process_tree_cleanup_failed = self
            .child
            .as_mut()
            .is_some_and(|child| !self.process_tree.terminate_tree(child.as_mut()));
        self.child.take();
        self.writer.take();
        let (stderr, stderr_truncated, capture_error) = match self.stderr_thread.take() {
            Some(handle) if join_thread_until(&handle, cleanup_until) => match handle.join() {
                Ok(Ok(captured)) => (captured.bytes, captured.truncated, None),
                Ok(Err(error)) => (Vec::new(), false, Some(error.to_string())),
                Err(_) => (Vec::new(), false, Some("stderr worker panicked".to_owned())),
            },
            Some(_) => (
                Vec::new(),
                false,
                Some("stderr worker did not stop within the one-second cleanup limit".to_owned()),
            ),
            None => (Vec::new(), false, None),
        };
        let reader_join_failed = self.reader_thread.take().is_some_and(|handle| {
            !join_thread_until(&handle, cleanup_until) || handle.join().is_err()
        });
        let writer_join_failed = self.writer_thread.take().is_some_and(|handle| {
            !join_thread_until(&handle, cleanup_until) || handle.join().is_err()
        });
        PluginError::WithDiagnostics {
            cause: Box::new(cause),
            stderr,
            stderr_truncated,
            capture_error,
            process_tree_cleanup_failed,
            reader_join_failed,
            writer_join_failed,
        }
    }
}

impl<M, F, A> Drop for PluginSession<M, F, A> {
    fn drop(&mut self) {
        let cleanup_until = Instant::now()
            .checked_add(WORKER_CLEANUP_LIMIT)
            .unwrap_or_else(Instant::now);
        if let Some(child) = self.child.as_mut() {
            let _ = self.process_tree.terminate_tree(child.as_mut());
        }
        self.writer.take();
        if let Some(handle) = self.writer_thread.take() {
            if join_thread_until(&handle, cleanup_until) {
                let _ = handle.join();
            }
        }
        if let Some(handle) = self.reader_thread.take() {
            if join_thread_until(&handle, cleanup_until) {
                let _ = handle.join();
            }
        }
        if let Some(handle) = self.stderr_thread.take() {
            if join_thread_until(&handle, cleanup_until) {
                let _ = handle.join();
            }
        }
    }
}

fn next_frame<A, V, F>(
    receiver: &Receiver<Result<Option<Envelope>, FrameError>>,
    child: &mut dyn ChildWrapper,
    cancel: &Cancel,
    eof_grace: Duration,
) -> Result<Envelope, PluginError<A, V, F>> {
    loop {
        if let Some(cause) = cancel.cause() {
            return Err(cancel_error(cause));
        }
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(Some(frame))) => {
                frame.validate_protocol()?;
                return Ok(frame);
            }
            Ok(Ok(None)) => return Err(eof_error(child, eof_grace, Some(cancel))?),
            Ok(Err(error)) => {
                return Err(frame_or_exit_error(child, error, eof_grace, Some(cancel))?)
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(eof_error(child, eof_grace, Some(cancel))?)
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(status) = child.try_wait().map_err(PluginError::Wait)? {
                    return Err(PluginError::Exited(status));
                }
            }
        }
    }
}

fn next_frame_with_grace<A, V, F>(
    receiver: &Receiver<Result<Option<Envelope>, FrameError>>,
    child: &mut dyn ChildWrapper,
    grace: Duration,
) -> Result<Envelope, PluginError<A, V, F>> {
    let Some(until) = Instant::now().checked_add(grace) else {
        return Err(PluginError::GraceExpired);
    };
    loop {
        let Some(remaining) = until.checked_duration_since(Instant::now()) else {
            return Err(PluginError::GraceExpired);
        };
        match receiver.recv_timeout(remaining.min(Duration::from_millis(20))) {
            Ok(Ok(Some(frame))) => {
                frame.validate_protocol()?;
                return Ok(frame);
            }
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                return Err(PluginError::MissingFrame);
            }
            Ok(Err(error)) => {
                return Err(frame_or_exit_error(
                    child,
                    error,
                    until.saturating_duration_since(Instant::now()),
                    None,
                )?)
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Some(status) = child.try_wait().map_err(PluginError::Wait)? {
                    return Err(PluginError::Exited(status));
                }
            }
        }
    }
}

fn write_frame_cancellable<A, V, F>(
    writer: &mpsc::Sender<WriterMessage>,
    frame: Envelope,
    cancel: &Cancel,
    child: &mut dyn ChildWrapper,
    exit_grace: Duration,
) -> Result<(), PluginError<A, V, F>> {
    let (completion, receiver) = mpsc::channel();
    writer
        .send(WriterMessage { frame, completion })
        .map_err(|_| PluginError::WriterThread)?;
    loop {
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => {
                return Err(frame_or_exit_error(child, error, exit_grace, Some(cancel))?)
            }
            Err(RecvTimeoutError::Disconnected) => return Err(PluginError::WriterThread),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(result) = completed_write_wins_cancellation(&receiver, cancel) {
                    return result;
                }
                if let Some(status) = child.try_wait().map_err(PluginError::Wait)? {
                    return Err(PluginError::Exited(status));
                }
            }
        }
    }
}

fn write_frame_control<A, V, F>(
    writer: &mpsc::Sender<WriterMessage>,
    frame: Envelope,
    grace: Duration,
) -> Result<(), PluginError<A, V, F>> {
    let (completion, receiver) = mpsc::channel();
    writer
        .send(WriterMessage { frame, completion })
        .map_err(|_| PluginError::WriterThread)?;
    match receiver.recv_timeout(grace) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(PluginError::Frame(error)),
        Err(RecvTimeoutError::Timeout) => Err(PluginError::WriterUnresponsive),
        Err(RecvTimeoutError::Disconnected) => Err(PluginError::WriterThread),
    }
}

fn completed_write_wins_cancellation<A, V, F>(
    receiver: &Receiver<Result<(), FrameError>>,
    cancel: &Cancel,
) -> Option<Result<(), PluginError<A, V, F>>> {
    let cause = cancel.cause()?;
    Some(match receiver.try_recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(PluginError::Frame(error)),
        Err(mpsc::TryRecvError::Empty) => Err(cancel_error(cause)),
        Err(mpsc::TryRecvError::Disconnected) => Err(PluginError::WriterThread),
    })
}

fn join_thread_within(handle: &thread::JoinHandle<impl Sized>, timeout: Duration) -> bool {
    let Some(until) = Instant::now().checked_add(timeout) else {
        return false;
    };
    join_thread_until(handle, until)
}

fn join_thread_until(handle: &thread::JoinHandle<impl Sized>, until: Instant) -> bool {
    while !handle.is_finished() {
        let now = Instant::now();
        if now >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(5).min(until.saturating_duration_since(now)));
    }
    true
}

fn expect_kind<A, V, F>(envelope: &Envelope, expected: Kind) -> Result<(), PluginError<A, V, F>> {
    if envelope.kind == expected {
        Ok(())
    } else {
        Err(PluginError::UnexpectedKind {
            expected,
            actual: envelope.kind,
        })
    }
}

fn expect_request_id<A, V, F>(
    envelope: &Envelope,
    expected: u64,
) -> Result<(), PluginError<A, V, F>> {
    if envelope.id == expected {
        Ok(())
    } else {
        Err(PluginError::UnexpectedId {
            expected,
            actual: envelope.id,
        })
    }
}

fn send_shutdown<A, V, F>(
    writer: &mpsc::Sender<WriterMessage>,
    id: u64,
    grace: Duration,
) -> Result<(), PluginError<A, V, F>> {
    write_frame_control(
        writer,
        Envelope {
            protocol: PROTOCOL.to_owned(),
            id,
            kind: Kind::Shutdown,
            body: serde_json::json!({}),
        },
        grace,
    )?;
    Ok(())
}

fn wait_for_exit<A, V, F>(
    receiver: &Receiver<Result<Option<Envelope>, FrameError>>,
    child: &mut dyn ChildWrapper,
    shutdown_grace: Duration,
) -> Result<ExitStatus, PluginError<A, V, F>> {
    let mut status = None;
    let mut stdout_closed = false;
    let Some(until) = Instant::now().checked_add(shutdown_grace) else {
        return Err(PluginError::ShutdownTimeout);
    };
    loop {
        if Instant::now() >= until {
            return Err(PluginError::ShutdownTimeout);
        }
        if status.is_none() {
            status = child.try_wait().map_err(PluginError::Wait)?;
        }
        if stdout_closed {
            if let Some(status) = status {
                return if status.success() {
                    Ok(status)
                } else {
                    Err(PluginError::Exited(status))
                };
            }
            thread::sleep(Duration::from_millis(20));
            status = child.try_wait().map_err(PluginError::Wait)?;
            if let Some(status) = status {
                return if status.success() {
                    Ok(status)
                } else {
                    Err(PluginError::Exited(status))
                };
            }
            continue;
        }
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(Some(_))) => return Err(PluginError::UnexpectedFrame),
            Ok(Err(error)) => return Err(PluginError::Frame(error)),
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => stdout_closed = true,
            Err(RecvTimeoutError::Timeout) => continue,
        }
    }
}

fn has_directory_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::CurDir | Component::ParentDir | Component::RootDir
        )
    }) || path.components().count() > 1
}

fn is_shell_script(path: &Path) -> bool {
    #[cfg(windows)]
    {
        path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn eof_error<A, V, F>(
    child: &mut dyn ChildWrapper,
    grace: Duration,
    cancel: Option<&Cancel>,
) -> Result<PluginError<A, V, F>, PluginError<A, V, F>> {
    let Some(until) = Instant::now().checked_add(grace) else {
        return Ok(PluginError::MissingFrame);
    };
    loop {
        match child.try_wait().map_err(PluginError::Wait)? {
            Some(status) => return Ok(PluginError::Exited(status)),
            None if Instant::now() < until => {
                if let Some(cause) = cancel.and_then(Cancel::cause) {
                    return Err(cancel_error(cause));
                }
                thread::sleep(Duration::from_millis(1));
            }
            None => return Ok(PluginError::MissingFrame),
        }
    }
}

fn frame_or_exit_error<A, V, F>(
    child: &mut dyn ChildWrapper,
    error: FrameError,
    grace: Duration,
    cancel: Option<&Cancel>,
) -> Result<PluginError<A, V, F>, PluginError<A, V, F>> {
    if matches!(
        error,
        FrameError::TruncatedLength | FrameError::TruncatedFrame
    ) || matches!(&error, FrameError::Io(source) if source.kind() == io::ErrorKind::BrokenPipe)
    {
        if let PluginError::Exited(status) = eof_error(child, grace, cancel)? {
            if !status.success() {
                return Ok(PluginError::Exited(status));
            }
        }
    }
    Ok(PluginError::Frame(error))
}

struct ProcessTree {
    #[cfg(unix)]
    group_id: Option<u32>,
}

impl ProcessTree {
    fn new(child: &dyn ChildWrapper) -> Self {
        Self {
            #[cfg(unix)]
            group_id: Some(child.id()),
        }
    }

    fn terminate_tree(&mut self, child: &mut dyn ChildWrapper) -> bool {
        // Unix descendants that deliberately leave this process group (for
        // example with setsid) are outside this host's cleanup boundary.
        let Some(until) = Instant::now().checked_add(WORKER_CLEANUP_LIMIT) else {
            return false;
        };
        #[cfg(unix)]
        {
            if self.group_id.is_none() {
                let _ = child.try_wait();
                return false;
            }
            loop {
                let _ = child.try_wait();
                match child.start_kill() {
                    Ok(()) => {}
                    Err(error) if error.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32) => {
                        return true;
                    }
                    Err(_) => return false,
                }
                #[cfg(target_os = "linux")]
                if self
                    .group_id
                    .and_then(linux_process_group_samples)
                    .is_some_and(|members| {
                        members
                            .iter()
                            .all(|member| matches!(member.state, 'Z' | 'X'))
                    })
                {
                    return true;
                }
                if Instant::now() >= until {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        #[cfg(windows)]
        {
            if child.start_kill().is_err() {
                return false;
            }
            loop {
                if child.try_wait().is_ok_and(|status| status.is_some()) {
                    return true;
                }
                if Instant::now() >= until {
                    return false;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            false
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
struct LinuxProcessSample {
    state: char,
}

#[cfg(target_os = "linux")]
fn linux_process_group_samples(group_id: u32) -> Option<Vec<LinuxProcessSample>> {
    let mut members = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()? {
        let entry = entry.ok()?;
        let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if file_name.parse::<u32>().is_err() {
            continue;
        }
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(stat) => stat,
            Err(error) if proc_entry_vanished(&error) => continue,
            Err(_) => return None,
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let Some(fields) = stat.get(close + 1..) else {
            continue;
        };
        let fields: Vec<&str> = fields.split_ascii_whitespace().collect();
        // After the parenthesized command name, stat fields start at state:
        // state, ppid, pgrp, ..., utime, stime, ..., starttime, ...
        let Some(state) = fields.first().and_then(|value| value.chars().next()) else {
            continue;
        };
        let Some(process_group) = fields.get(2).and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        if process_group == group_id {
            members.push(LinuxProcessSample { state });
        }
    }
    Some(members)
}

#[cfg(target_os = "linux")]
fn proc_entry_vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        || error.raw_os_error() == Some(nix::errno::Errno::ESRCH as i32)
}

#[cfg(all(test, target_os = "linux"))]
/// Trace: FR-013-AC-9, TC-026; cleanup skips only disappeared /proc members.
#[test]
fn proc_scan_skips_only_disappeared_entries() {
    assert!(proc_entry_vanished(&io::Error::from(
        io::ErrorKind::NotFound
    )));
    assert!(proc_entry_vanished(&io::Error::from_raw_os_error(
        nix::errno::Errno::ESRCH as i32
    )));
    assert!(!proc_entry_vanished(&io::Error::from(
        io::ErrorKind::PermissionDenied
    )));
}

struct CapturedStderr {
    bytes: Vec<u8>,
    truncated: bool,
}

fn capture_stderr(mut stderr: impl Read, maximum: u64) -> io::Result<CapturedStderr> {
    let maximum = usize::try_from(maximum).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut truncated = false;
    loop {
        let count = match stderr.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let retained = maximum.saturating_sub(bytes.len()).min(count);
        bytes.extend_from_slice(&buffer[..retained]);
        truncated |= retained < count;
    }
    Ok(CapturedStderr { bytes, truncated })
}

fn join_stderr<A, V, F>(
    handle: thread::JoinHandle<io::Result<CapturedStderr>>,
    timeout: Duration,
) -> Result<(Vec<u8>, bool), PluginError<A, V, F>> {
    if !join_thread_within(&handle, timeout.min(WORKER_CLEANUP_LIMIT)) {
        return Err(PluginError::WorkerJoinTimeout("stderr"));
    }
    let captured = handle
        .join()
        .map_err(|_| PluginError::CaptureThread)?
        .map_err(PluginError::Stderr)?;
    Ok((captured.bytes, captured.truncated))
}

fn join_reader<A, V, F>(
    handle: thread::JoinHandle<()>,
    timeout: Duration,
) -> Result<(), PluginError<A, V, F>> {
    if !join_thread_within(&handle, timeout.min(WORKER_CLEANUP_LIMIT)) {
        return Err(PluginError::WorkerJoinTimeout("stdout reader"));
    }
    handle.join().map_err(|_| PluginError::ReaderThread)
}

fn cancel_error<A, V, F>(cause: CancelCause) -> PluginError<A, V, F> {
    match cause {
        CancelCause::Requested => PluginError::Cancelled,
        CancelCause::Deadline => PluginError::TimedOut,
    }
}

/// Errors from the plugin process boundary. The caller keeps admission and
/// typed FR-331 result validation errors in their original error types.
#[derive(Debug, thiserror::Error)]
pub enum PluginError<A, V, F> {
    /// An explicitly requested resource ceiling has no supported enforcement
    /// mechanism on this platform. No provider is launched.
    #[error("{limit} is unsupported on platform {platform}")]
    UnsupportedPlatform {
        /// The resource setting the caller explicitly selected.
        limit: &'static str,
        /// The operating system without a supported mechanism.
        platform: &'static str,
    },
    /// The original typed failure plus bounded diagnostics captured while
    /// terminating and joining the plugin process workers.
    #[error("{cause}")]
    WithDiagnostics {
        /// The original protocol, process, validation or cancellation failure.
        cause: Box<PluginError<A, V, F>>,
        /// Bounded opaque stderr captured before the error was returned.
        stderr: Vec<u8>,
        /// Whether stderr bytes beyond the configured retention limit existed.
        stderr_truncated: bool,
        /// A stderr capture failure, if one occurred while preserving the cause.
        capture_error: Option<String>,
        /// Whether a process-group or Job Object member missed the cleanup bound.
        process_tree_cleanup_failed: bool,
        /// Whether the stdout reader worker failed to join.
        reader_join_failed: bool,
        /// Whether the stdin writer worker failed to join.
        writer_join_failed: bool,
    },
    /// The requested executable had no directory component and was refused
    /// instead of being looked up through `PATH`.
    #[error("plugin executable {0:?} must be an explicit path with a directory component")]
    BareExecutableName(PathBuf),
    /// Windows batch scripts would invoke a command shell.
    #[error("plugin executable {0:?} cannot be a Windows batch script")]
    ShellScriptExecutable(PathBuf),
    /// The session did not contain a hello-admitted manifest.
    #[error("plugin session has no admitted manifest")]
    MissingManifest,
    /// Starting the caller-named executable failed.
    #[error("could not start plugin {path:?}: {source}")]
    Spawn {
        /// The executable path selected by the caller.
        path: PathBuf,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// A child-process pipe was unavailable.
    #[error("plugin child did not expose {0}")]
    MissingPipe(&'static str),
    /// The session was already terminated after an earlier failure.
    #[error("the plugin session is closed")]
    SessionClosed,
    /// A pipe read or write failed.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// Child process status inspection failed.
    #[error("plugin process wait failed: {0}")]
    Wait(#[source] io::Error),
    /// The plugin closed stdout without the expected frame.
    #[error("plugin closed stdout before the expected message")]
    MissingFrame,
    /// The plugin exited unsuccessfully or before the protocol completed.
    #[error("plugin exited with status {0}")]
    Exited(ExitStatus),
    /// A message kind differed from the required lifecycle message.
    #[error("expected plugin message {expected:?}, got {actual:?}")]
    UnexpectedKind {
        /// The message kind required at this protocol step.
        expected: Kind,
        /// The kind received from the plugin.
        actual: Kind,
    },
    /// A plugin reply named a request id the host did not assign.
    #[error("expected plugin reply id {expected}, got {actual}")]
    UnexpectedId {
        /// The request id assigned by the host.
        expected: u64,
        /// The id included in the plugin reply.
        actual: u64,
    },
    /// The session exhausted its monotonically increasing request ids.
    #[error("plugin session exhausted request identifiers")]
    RequestIdsExhausted,
    /// A plugin sent a second frame after its result and before exit.
    #[error("plugin sent an unexpected frame after its terminal result")]
    UnexpectedFrame,
    /// Caller cancellation reached its grace-period end without a result.
    #[error("plugin did not settle cancellation within the grace period")]
    GraceExpired,
    /// The child did not exit after receiving the shutdown frame.
    #[error("plugin did not exit within the shutdown grace period")]
    ShutdownTimeout,
    /// The plugin process group or Job Object remained alive after termination.
    #[error("plugin process group did not stop within the one-second cleanup limit")]
    ProcessTreeCleanupTimeout,
    /// The caller cancelled the plugin run.
    #[error("plugin run was cancelled")]
    Cancelled,
    /// The caller deadline elapsed while the plugin run remained open.
    #[error("plugin run exceeded its caller-owned deadline")]
    TimedOut,
    /// The plugin sent a typed `fault` body.
    #[error("plugin sent a typed fault")]
    Fault(F),
    /// The caller rejected the FR-331 hello manifest during admission.
    #[error("plugin manifest admission failed")]
    ManifestAdmission(A),
    /// The caller's typed FR-331 reader rejected the result.
    #[error("plugin result validation failed")]
    ResultValidation(V),
    /// A typed request or fault body could not be serialized or deserialized.
    #[error("plugin typed JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    /// The per-request deadline thread panicked.
    #[error("plugin request timer terminated unexpectedly")]
    TimerThread,
    /// The stdout frame thread panicked.
    #[error("plugin frame reader thread terminated unexpectedly")]
    ReaderThread,
    /// The stdin frame writer thread stopped unexpectedly.
    #[error("plugin frame writer thread terminated unexpectedly")]
    WriterThread,
    /// A control frame could not be written within the cancellation grace.
    #[error("plugin frame writer did not complete within the grace period")]
    WriterUnresponsive,
    /// A process I/O worker remained alive after bounded cleanup.
    #[error("plugin {0} worker did not stop within the cleanup grace")]
    WorkerJoinTimeout(&'static str),
    /// A named process I/O worker could not be started.
    #[error("could not start plugin {worker} worker: {source}")]
    WorkerSpawn {
        /// The worker role that failed to start.
        worker: &'static str,
        /// The operating-system thread creation error.
        #[source]
        source: io::Error,
    },
    /// The stderr capture thread panicked.
    #[error("plugin stderr capture thread terminated unexpectedly")]
    CaptureThread,
    /// Reading opaque plugin stderr failed.
    #[error("plugin stderr capture failed: {0}")]
    Stderr(#[source] io::Error),
}

impl<A, V, F> PluginError<A, V, F> {
    fn from_spawn(path: &Path, source: io::Error) -> Self {
        Self::Spawn {
            path: path.to_path_buf(),
            source,
        }
    }

    fn replace_primary_cause(self, replacement: Self) -> Self {
        match self {
            Self::WithDiagnostics {
                stderr,
                stderr_truncated,
                capture_error,
                process_tree_cleanup_failed,
                reader_join_failed,
                writer_join_failed,
                ..
            } => Self::WithDiagnostics {
                cause: Box::new(replacement),
                stderr,
                stderr_truncated,
                capture_error,
                process_tree_cleanup_failed,
                reader_join_failed,
                writer_join_failed,
            },
            _ => replacement,
        }
    }

    /// Return the primary typed failure beneath any captured diagnostics.
    #[must_use]
    pub fn primary_cause(&self) -> &Self {
        match self {
            Self::WithDiagnostics { cause, .. } => cause.primary_cause(),
            cause => cause,
        }
    }
}

/// Errors while framing, canonicalizing or reading a plugin message.
#[derive(Debug, Error)]
pub enum FrameError {
    /// The input stream ended partway through an eight-byte length word.
    #[error("plugin frame ended partway through its length prefix")]
    TruncatedLength,
    /// The input stream ended before all declared frame bytes arrived.
    #[error("plugin frame ended before its declared length")]
    TruncatedFrame,
    /// A frame exceeded the caller's per-frame limit.
    #[error("plugin frame length {actual} exceeds limit {maximum}")]
    FrameTooLarge {
        /// The encoded frame's declared size.
        actual: u64,
        /// The caller's maximum frame size.
        maximum: u64,
    },
    /// A run exceeded the caller's aggregate byte limit.
    #[error("plugin run byte count {actual} exceeds limit {maximum}")]
    RunTooLarge {
        /// The aggregate encoded bytes requested or received.
        actual: u64,
        /// The caller's maximum total bytes.
        maximum: u64,
    },
    /// A length or aggregate count could not be represented safely.
    #[error("plugin frame byte count overflow")]
    TotalTooLarge,
    /// The JSON bytes were valid but not their exact RFC 8785 encoding.
    #[error("plugin frame is not RFC 8785 canonical JSON")]
    NonCanonical,
    /// The envelope used an identity other than the sole accepted protocol.
    #[error("plugin protocol identity {0:?} is not accepted")]
    WrongProtocol(String),
    /// JSON parsing or typed body conversion failed.
    #[error("plugin frame JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    /// Canonical encoding failed or exceeded its configured limit.
    #[error("plugin frame canonical encoding failed: {0}")]
    Canonical(#[from] filament_canonical::Error),
    /// An input or output operation failed.
    #[error("plugin frame I/O failed: {0}")]
    Io(#[from] io::Error),
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod tests {
    use super::{
        spawn_writer, write_frame_control, Envelope, FrameError, FrameLimits, FrameReader,
        FrameWriter, Kind, PluginError, PluginSession, RunLimits, SessionStart, PROTOCOL,
    };
    use filament_exact::Cancel;
    use filament_exact::CancelCause;
    use serde::{Deserialize, Serialize};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[derive(Debug, Deserialize, PartialEq)]
    struct TestManifest {
        identity: String,
        advertises: Vec<String>,
    }

    #[derive(Serialize)]
    struct TestRequest {
        items: Vec<String>,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct TestResult {
        identity: String,
        items: Vec<String>,
    }

    const LIMITS: FrameLimits = FrameLimits {
        max_frame_bytes: 1024,
        max_total_bytes: 4096,
    };

    #[test]
    fn frame_round_trips_one_canonical_value() {
        let envelope = Envelope {
            protocol: PROTOCOL.to_owned(),
            id: 7,
            kind: Kind::Request,
            body: serde_json::json!({"z": 1, "a": true}),
        };
        let mut bytes = Vec::new();
        FrameWriter::new(&mut bytes, LIMITS)
            .write(&envelope)
            .expect("canonical frame writes");
        assert_eq!(
            u64::from_be_bytes(bytes[..8].try_into().expect("length")),
            (bytes.len() - 8) as u64
        );
        let mut reader = FrameReader::new(bytes.as_slice(), LIMITS);
        assert_eq!(
            reader.read::<Envelope>().expect("frame reads"),
            Some(envelope)
        );
        assert_eq!(reader.read::<Envelope>().expect("clean EOF"), None);
    }

    /// Trace: FR-013-AC-7, TC-024; refuse non-canonical and oversized input before decoding.
    #[test]
    fn reader_rejects_noncanonical_and_oversized_frames() {
        let mut noncanonical = (13_u64).to_be_bytes().to_vec();
        noncanonical.extend_from_slice(b"{\"b\":1,\"a\":2}");
        assert!(matches!(
            FrameReader::new(noncanonical.as_slice(), LIMITS).read::<serde_json::Value>(),
            Err(FrameError::NonCanonical)
        ));

        let oversized = (1025_u64).to_be_bytes();
        assert!(matches!(
            FrameReader::new(oversized.as_slice(), LIMITS).read::<serde_json::Value>(),
            Err(FrameError::FrameTooLarge { .. })
        ));
    }

    /// Trace: FR-013-AC-7, TC-024; input and output share one aggregate frame budget.
    #[test]
    fn writer_and_reader_enforce_aggregate_bytes() {
        let value = serde_json::json!("x");
        let small = FrameLimits {
            max_frame_bytes: 32,
            max_total_bytes: 10,
        };
        let mut bytes = Vec::new();
        let mut writer = FrameWriter::new(&mut bytes, small);
        assert!(matches!(
            writer.write(&value),
            Err(FrameError::RunTooLarge { .. })
        ));
        let mut framed = Vec::new();
        FrameWriter::new(&mut framed, LIMITS)
            .write(&value)
            .expect("first frame writes");
        let mut reader = FrameReader::new(framed.as_slice(), small);
        assert!(matches!(
            reader.read::<serde_json::Value>(),
            Err(FrameError::RunTooLarge { .. })
        ));
    }

    /// Trace: FR-013-AC-2, TC-023; reject protocol identity before decoding a typed body.
    #[test]
    fn body_decode_requires_protocol_identity() {
        let envelope = Envelope {
            protocol: "other/v1".to_owned(),
            id: 1,
            kind: Kind::Hello,
            body: serde_json::json!({"identity": "p"}),
        };
        assert!(matches!(
            envelope.decode_body::<serde_json::Value>(),
            Err(FrameError::WrongProtocol(_))
        ));
    }

    fn failure_fixture() -> std::path::PathBuf {
        ensure_fixture_runtime("python3").unwrap_or_else(|message| panic!("{message}"));
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/failure-plugin.py")
    }

    fn echo_fixture() -> std::path::PathBuf {
        ensure_fixture_runtime("python3").unwrap_or_else(|message| panic!("{message}"));
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/echo-plugin.py")
    }

    fn ensure_fixture_runtime(executable: &str) -> Result<(), String> {
        let available = Command::new(executable)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        if available {
            Ok(())
        } else {
            Err(format!(
                "filament-plugin-host tests require fixture runtime {executable:?}; install Python 3 and rerun make test"
            ))
        }
    }

    fn ready_fixture_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "filament-plugin-host-ready-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time is after epoch")
                .as_nanos()
        ))
    }

    struct StopEscapedFixture {
        release: std::path::PathBuf,
        stop: std::path::PathBuf,
        armed: bool,
    }

    impl StopEscapedFixture {
        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for StopEscapedFixture {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            let _ = std::fs::write(&self.release, b"release");
            let _ = std::fs::write(&self.stop, b"stop");
        }
    }

    fn cancel_after_fixture_ready(
        path: std::path::PathBuf,
        cancel: Cancel,
    ) -> thread::JoinHandle<Instant> {
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !path.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                path.exists(),
                "fixture reaches the synchronized cancellation point"
            );
            let cancelled_at = Instant::now();
            cancel.cancel(CancelCause::Requested);
            cancelled_at
        })
    }

    fn session_limits() -> RunLimits {
        RunLimits {
            frames: LIMITS,
            max_stderr_bytes: 128,
            max_memory_bytes: 4_294_967_296,
            memory_limit_requested: false,
            max_cpu_ms: 600_000,
            cancellation_grace: Duration::from_millis(250),
        }
    }

    fn test_request() -> TestRequest {
        TestRequest {
            items: vec!["item-1".to_owned()],
        }
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-1, FR-013-AC-2, FR-013-AC-3, TC-023; admit hello and serve zero or multiple requests.
    #[test]
    fn session_admits_hello_then_accepts_zero_or_multiple_requests() {
        let cancel = Cancel::new();
        let executable = echo_fixture();
        for request_count in 0..=2 {
            let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
                SessionStart {
                    executable: &executable,
                    arguments: &[],
                    limits: session_limits(),
                    cancel: &cancel,
                },
                |manifest| {
                    (manifest.identity == "agent-ix/provider/test")
                        .then_some(())
                        .ok_or_else(|| "unexpected identity".to_owned())
                },
            )
            .expect("hello is admitted before any request exists");
            assert_eq!(
                session
                    .manifest()
                    .map(|manifest| manifest.identity.as_str()),
                Some("agent-ix/provider/test")
            );
            for index in 0..request_count {
                let item = format!("item-{}", index + 1);
                let request = TestRequest {
                    items: vec![item.clone()],
                };
                let result = session
                    .request(&request, &cancel, |manifest, result: &TestResult| {
                        (manifest.identity == result.identity && result.items == request.items)
                            .then_some(())
                            .ok_or_else(|| "result did not match request".to_owned())
                    })
                    .expect("session returns each validated result");
                assert_eq!(result.items, [item]);
            }
            let finished = session
                .shutdown()
                .expect("session shuts down after zero, one, or two requests");
            assert_eq!(finished.manifest.identity, "agent-ix/provider/test");
            assert_eq!(finished.stderr, b"opaque provider diagnostic\n");
        }
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-5, TC-025; return a validated settlement received within cancellation grace.
    #[test]
    fn session_preserves_valid_result_received_during_cancel_grace() {
        let cancel = Cancel::new();
        let notifier = cancel.clone();
        let ready = ready_fixture_path();
        let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
        let executable = echo_fixture();
        let arguments = [OsString::from("wait-cancel"), ready.as_os_str().to_owned()];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = test_request();
        let result = session
            .request(&request, &cancel, |manifest, result: &TestResult| {
                (manifest.identity == result.identity && result.items == request.items)
                    .then_some(())
                    .ok_or_else(|| "invalid settlement".to_owned())
            })
            .expect("valid cancellation-grace settlement is retained");
        assert_eq!(result.items, request.items);
        cancellation.join().expect("cancellation sender exits");
        session.shutdown().expect("settled session shuts down");
        let _ = std::fs::remove_file(ready);
    }

    /// Trace: FR-013-AC-5, TC-025; a completed writer notification wins the simultaneous cancel.
    #[test]
    fn completed_write_notification_wins_cancellation() {
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let (sender, receiver) = super::mpsc::channel();
        sender.send(Ok(())).expect("writer completion is queued");
        let result = super::completed_write_wins_cancellation::<String, String, serde_json::Value>(
            &receiver, &cancel,
        );
        assert!(matches!(result, Some(Ok(()))));
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-2, FR-013-AC-4, TC-023, TC-024; preserve admission, validation, plugin fault, and exit failures.
    #[test]
    fn session_reports_admission_result_fault_and_exit_failures_with_diagnostics() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("echo")];
        let rejected = match PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Err::<(), _>("rejected hello".to_owned()),
        ) {
            Ok(_) => panic!("admission rejection stops before a request"),
            Err(error) => error,
        };
        assert!(matches!(
            rejected.primary_cause(),
            PluginError::ManifestAdmission(_)
        ));

        for (mode, expected) in [
            ("invalid-result", "validation"),
            ("fault", "fault"),
            ("nonzero", "exit"),
        ] {
            let arguments = [OsString::from(mode)];
            let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
                SessionStart {
                    executable: &executable,
                    arguments: &arguments,
                    limits: session_limits(),
                    cancel: &cancel,
                },
                |_manifest| Ok::<(), String>(()),
            )
            .expect("hello is admitted");
            let request = test_request();
            let result = session.request(&request, &cancel, |_, result: &TestResult| {
                (result.identity == "agent-ix/provider/test")
                    .then_some(())
                    .ok_or_else(|| "unexpected identity".to_owned())
            });
            let error = result.expect_err("fixture failure is preserved");
            match expected {
                "validation" => assert!(matches!(
                    error.primary_cause(),
                    PluginError::ResultValidation(_)
                )),
                "fault" => assert!(matches!(error.primary_cause(), PluginError::Fault(_))),
                "exit" => assert!(
                    matches!(error.primary_cause(), PluginError::Exited(status) if status.code() == Some(17))
                ),
                _ => unreachable!(),
            }
            let PluginError::WithDiagnostics { stderr, .. } = &error else {
                panic!("failures retain process diagnostics");
            };
            if expected == "exit" {
                assert!(stderr
                    .windows(b"plugin exited with failure".len())
                    .any(|window| window == b"plugin exited with failure"));
            }
        }
    }

    /// Trace: FR-013-AC-4, FR-013-AC-5, TC-024, TC-025; a plugin fault during cancellation grace remains a fault.
    #[cfg(unix)]
    #[test]
    fn cancellation_grace_preserves_plugin_faults() {
        let cancel = Cancel::new();
        let notifier = cancel.clone();
        let ready = ready_fixture_path();
        let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
        let executable = failure_fixture();
        let arguments = [
            OsString::from("fault-after-cancel"),
            ready.as_os_str().to_owned(),
        ];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = test_request();
        let error = session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect_err("fault during cancellation grace is not remapped");
        assert!(matches!(error.primary_cause(), PluginError::Fault(_)));
        cancellation.join().expect("cancellation sender exits");
        let _ = std::fs::remove_file(ready);
    }

    /// Trace: FR-013-AC-5, FR-013-AC-9, TC-025; grace expiry kills the process group and joins workers within one second.
    #[cfg(unix)]
    #[test]
    fn cancellation_grace_expiry_terminates_the_plugin() {
        let cancel = Cancel::new();
        let notifier = cancel.clone();
        let ready = ready_fixture_path();
        let executable = failure_fixture();
        let arguments = [
            OsString::from("ignore-cancel"),
            ready.as_os_str().to_owned(),
        ];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        assert_eq!(
            session.manifest().expect("admitted manifest").identity,
            "agent-ix/provider/test"
        );
        let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
        let grace = session.limits.cancellation_grace;
        #[cfg(target_os = "linux")]
        let group_id = session.child.as_ref().expect("admitted plugin child").id();
        let request = test_request();
        let error = session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect_err("missing settlement expires cancellation grace");
        let finished_at = Instant::now();
        let cancelled_at = cancellation.join().expect("cancellation sender exits");
        assert!(matches!(error.primary_cause(), PluginError::Cancelled));
        let elapsed = finished_at.duration_since(cancelled_at);
        assert!(elapsed >= grace, "cancellation must wait for grace expiry");
        assert!(
            elapsed < grace + Duration::from_secs(1),
            "cleanup finishes within one second after grace expiry"
        );
        assert!(matches!(
            &error,
            PluginError::WithDiagnostics {
                process_tree_cleanup_failed: false,
                reader_join_failed: false,
                writer_join_failed: false,
                ..
            }
        ));
        #[cfg(target_os = "linux")]
        assert!(
            super::linux_process_group_samples(group_id)
                .expect("read plugin process group")
                .iter()
                .all(|member| matches!(member.state, 'Z' | 'X')),
            "the plugin and descendants have stopped running"
        );
        let _ = std::fs::remove_file(ready);
    }

    /// Trace: FR-013-AC-9, FR-013-AC-10, TC-026; kill descendants holding inherited pipes.
    #[cfg(unix)]
    #[test]
    fn shutdown_kills_descendant_holding_stdout_and_bounds_reader_join() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("descendant-hang")];
        let mut limits = session_limits();
        limits.cancellation_grace = Duration::from_millis(100);
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits,
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = test_request();
        session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect("plugin settles the request");
        let started = Instant::now();
        let error = session
            .shutdown()
            .expect_err("inherited stdout remains open");
        assert!(matches!(
            error.primary_cause(),
            PluginError::ShutdownTimeout
        ));
        assert!(started.elapsed() < Duration::from_secs(2));
        match error {
            PluginError::WithDiagnostics {
                reader_join_failed,
                writer_join_failed,
                ..
            } => {
                assert!(
                    !reader_join_failed,
                    "group cleanup releases inherited stdout"
                );
                assert!(!writer_join_failed, "shutdown releases the stdin writer");
            }
            other => panic!("expected cleanup diagnostics, got {other:?}"),
        }
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-7, FR-013-AC-9, FR-013-AC-10, TC-024, TC-026; preserve truncated frames and bound stderr.
    #[test]
    fn session_preserves_truncated_hello_status_and_bounds_stderr() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let eof_arguments = [OsString::from("eof-before-hello")];
        let eof_error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &eof_arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        ) {
            Ok(_) => panic!("EOF before hello preserves the child's exit status"),
            Err(error) => error,
        };
        assert!(matches!(
            eof_error.primary_cause(),
            PluginError::Exited(status) if status.code() == Some(17)
        ));

        let arguments = [OsString::from("truncated-hello")];
        let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        ) {
            Ok(_) => panic!("truncated hello fails"),
            Err(error) => error,
        };
        assert!(matches!(
            error.primary_cause(),
            PluginError::Exited(status) if status.code() == Some(17)
        ));

        let arguments = [OsString::from("stderr")];
        let mut limits = session_limits();
        limits.max_stderr_bytes = 17;
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits,
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = test_request();
        session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect("request succeeds");
        let finished = session.shutdown().expect("shutdown succeeds");
        assert_eq!(finished.stderr, vec![b'x'; 17]);
        assert!(finished.stderr_truncated);
    }

    /// Trace: FR-013-AC-13, TC-027; report an actionable fixture runtime prerequisite.
    #[test]
    fn fixture_runtime_prerequisite_names_python3() {
        assert_eq!(ensure_fixture_runtime("python3"), Ok(()));
        assert_eq!(
            ensure_fixture_runtime("filament-plugin-host-python3-missing-test"),
            Err("filament-plugin-host tests require fixture runtime \"filament-plugin-host-python3-missing-test\"; install Python 3 and rerun make test".to_owned())
        );
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-6, TC-025; deadlines interrupt a blocked request write.
    #[test]
    fn blocked_request_write_observes_deadline_within_a_bounded_interval() {
        let cancel = Cancel::new();
        let notifier = cancel.clone();
        let ready = ready_fixture_path();
        let ready_for_thread = ready.clone();
        let cancellation = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !ready_for_thread.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                ready_for_thread.exists(),
                "blocked fixture is synchronized before timeout"
            );
            notifier.cancel(CancelCause::Deadline);
        });
        let executable = failure_fixture();
        let arguments = [
            OsString::from("blocked-write"),
            ready.as_os_str().to_owned(),
        ];
        let mut limits = session_limits();
        limits.frames.max_frame_bytes = 2 * 1024 * 1024;
        limits.frames.max_total_bytes = 4 * 1024 * 1024;
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits,
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = TestRequest {
            items: vec!["x".repeat(1024 * 1024)],
        };
        let started = Instant::now();
        let error = session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect_err("deadline interrupts a blocked request write");
        assert!(matches!(error.primary_cause(), PluginError::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(2));
        cancellation.join().expect("deadline sender exits");
        let _ = std::fs::remove_file(ready);
    }

    /// Trace: FR-013-AC-1, TC-023; refuse bare executable names.
    #[cfg(unix)]
    #[test]
    fn session_refuses_bare_executable_names() {
        let cancel = Cancel::new();
        let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: Path::new("bare-plugin-name"),
                arguments: &[],
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        ) {
            Ok(_) => panic!("bare executable names are not resolved through PATH"),
            Err(error) => error,
        };
        assert!(matches!(error, PluginError::BareExecutableName(_)));
    }

    /// Trace: FR-013-AC-2, TC-023; reject protocol identity before manifest admission.
    #[cfg(unix)]
    #[test]
    fn session_rejects_wrong_protocol_before_admission() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("wrong-protocol")];
        let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        ) {
            Ok(_) => panic!("wrong protocol must not reach admission"),
            Err(error) => error,
        };
        assert!(matches!(
            error.primary_cause(),
            PluginError::Frame(FrameError::WrongProtocol(_))
        ));
    }

    /// Trace: FR-013-AC-4, FR-013-AC-7, TC-024; reject a response correlated to another request.
    #[cfg(unix)]
    #[test]
    fn session_rejects_wrong_request_id() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("wrong-id")];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let error = session
            .request(
                &test_request(),
                &cancel,
                |_manifest, _result: &TestResult| Ok::<(), String>(()),
            )
            .expect_err("wrong request id is rejected");
        assert!(matches!(
            error.primary_cause(),
            PluginError::UnexpectedId {
                expected: 1,
                actual: 2
            }
        ));
    }

    /// Trace: TC-026; verify the escaped fixture's request marker names its own path.
    #[cfg(target_os = "macos")]
    #[test]
    fn escaped_fixture_request_marker_is_distinct_from_cleanup_marker() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let ready = ready_fixture_path();
        let writing = PathBuf::from(format!("{}.writing", ready.display()));
        let release = PathBuf::from(format!("{}.release", ready.display()));
        let stop = PathBuf::from(format!("{}.stop", ready.display()));
        let mut stop_escaped_fixture = StopEscapedFixture {
            release: release.clone(),
            stop: stop.clone(),
            armed: true,
        };
        let done = PathBuf::from(format!("{}.done", ready.display()));
        let request_marker = PathBuf::from(format!("{}.request", ready.display()));
        let arguments = [
            OsString::from("escaped-descendant-memory"),
            ready.as_os_str().to_owned(),
            writing.as_os_str().to_owned(),
            release.as_os_str().to_owned(),
            stop.as_os_str().to_owned(),
            done.as_os_str().to_owned(),
            request_marker.as_os_str().to_owned(),
        ];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !writing.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            writing.exists(),
            "escaped descendant exposed its partial write"
        );
        assert!(!ready.exists(), "ready is hidden before release");
        std::fs::write(&release, b"release").expect("release complete JSON publication");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ready.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(ready.exists(), "complete JSON is published");

        session
            .request(
                &test_request(),
                &cancel,
                |_manifest, _result: &TestResult| Ok::<(), String>(()),
            )
            .expect("fixture accepts the request");
        assert!(
            request_marker.exists(),
            "the request marker uses its declared argv path"
        );
        assert!(
            !done.exists(),
            "request handling does not forge the cleanup-complete marker"
        );

        std::fs::write(&stop, b"stop").expect("release escaped descendant fixture");
        let deadline = Instant::now() + Duration::from_secs(1);
        while !done.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            done.exists(),
            "escaped descendant exits after cleanup signal"
        );
        stop_escaped_fixture.disarm();
        let _ = std::fs::remove_file(ready);
        let _ = std::fs::remove_file(writing);
        let _ = std::fs::remove_file(release);
        let _ = std::fs::remove_file(stop);
        let _ = std::fs::remove_file(done);
        let _ = std::fs::remove_file(request_marker);
    }

    #[test]
    fn escaped_fixture_guard_disarm_preserves_cleanup_without_recreating_markers() {
        let base = ready_fixture_path();
        let release = PathBuf::from(format!("{}.release", base.display()));
        let stop = PathBuf::from(format!("{}.stop", base.display()));
        let mut guard = StopEscapedFixture {
            release: release.clone(),
            stop: stop.clone(),
            armed: true,
        };
        guard.disarm();
        drop(guard);
        assert!(!release.exists());
        assert!(!stop.exists());

        let guard = StopEscapedFixture {
            release: release.clone(),
            stop: stop.clone(),
            armed: true,
        };
        drop(guard);
        assert!(release.exists(), "armed cleanup releases publication wait");
        assert!(stop.exists(), "armed cleanup stops escaped fixture");
        let _ = std::fs::remove_file(release);
        let _ = std::fs::remove_file(stop);
    }

    struct SlowWriter;

    impl std::io::Write for SlowWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            thread::sleep(Duration::from_millis(500));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Trace: FR-013-AC-5, FR-013-AC-9, TC-025; control writes use the configured grace.
    #[test]
    fn cancellation_control_write_wait_is_bounded_by_grace() {
        let (writer, worker) = spawn_writer(
            SlowWriter,
            LIMITS.max_frame_bytes,
            std::sync::Arc::new(super::ByteBudget::new(LIMITS.max_total_bytes)),
        )
        .expect("writer worker starts");
        let grace = Duration::from_millis(80);
        let started = Instant::now();
        let error = write_frame_control::<String, String, String>(
            &writer,
            Envelope {
                protocol: PROTOCOL.to_owned(),
                id: 1,
                kind: Kind::Cancel,
                body: serde_json::json!({"id": 1}),
            },
            grace,
        )
        .expect_err("blocked control write is bounded");
        assert!(matches!(error, PluginError::WriterUnresponsive));
        assert!(started.elapsed() >= Duration::from_millis(60));
        assert!(started.elapsed() < Duration::from_millis(250));
        drop(writer);
        assert!(super::join_thread_within(&worker, Duration::from_secs(1)));
        worker
            .join()
            .expect("worker exits after its bounded fake write");
    }

    /// Trace: FR-013-AC-7, TC-024; charge hello, requests and results to one session budget.
    #[cfg(unix)]
    #[test]
    fn session_shares_aggregate_byte_budget_across_directions() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("echo")];
        let mut limits = session_limits();
        limits.frames.max_total_bytes = 400;
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits,
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello fits within the shared run budget");
        let request = TestRequest {
            items: vec!["x".repeat(160)],
        };
        let error = session
            .request(&request, &cancel, |_manifest, _result: &TestResult| {
                Ok::<(), String>(())
            })
            .expect_err("the response exceeds the combined hello/request/response budget");
        assert!(matches!(
            error.primary_cause(),
            PluginError::Frame(FrameError::RunTooLarge { .. })
        ));
    }

    /// Trace: FR-013-AC-7, TC-024; reject frames sent after the request result.
    #[cfg(unix)]
    #[test]
    fn session_rejects_extra_frame_after_result() {
        let cancel = Cancel::new();
        let executable =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extra-frame-plugin.py");
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &[],
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        session
            .request(
                &test_request(),
                &cancel,
                |_manifest, _result: &TestResult| Ok::<(), String>(()),
            )
            .expect("the primary result is valid");
        let error = session
            .shutdown()
            .expect_err("post-result frames are rejected");
        assert!(matches!(
            error.primary_cause(),
            PluginError::UnexpectedFrame
        ));
    }
    /// Trace: FR-013-AC-9, FR-013-AC-10, TC-026; clean shutdown kills descendants with detached standard streams.
    #[cfg(unix)]
    #[test]
    fn clean_shutdown_terminates_detached_stdio_descendant() {
        let cancel = Cancel::new();
        let executable = failure_fixture();
        let arguments = [OsString::from("detached-stdio")];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        session
            .request(
                &test_request(),
                &cancel,
                |_manifest, _result: &TestResult| Ok::<(), String>(()),
            )
            .expect("plugin returns a valid result");
        let started = Instant::now();
        session
            .shutdown()
            .expect("shutdown reaps detached descendants");
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-6, TC-025.
    #[test]
    fn request_timeout_rejects_a_reply_arriving_inside_the_receive_wait() {
        let parent = Cancel::new();
        let executable = echo_fixture();
        let arguments = [OsString::from("delay-result"), OsString::from("210")];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &parent,
            },
            |_| Ok(()),
        )
        .expect("real delayed provider admitted");
        let mut received = false;
        let error = session
            .request_with_timeout(
                &test_request(),
                &parent,
                Duration::from_millis(200),
                |_, result: &TestResult| {
                    received = true;
                    assert_eq!(result.items, ["item-1"]);
                    Ok::<(), String>(())
                },
            )
            .expect_err("a ready frame after the deadline must not win the wait");
        assert!(
            received,
            "the regression must reach the actual delayed result frame"
        );
        assert!(
            matches!(error.primary_cause(), PluginError::TimedOut),
            "{error:?}"
        );
        assert_eq!(
            parent.cause(),
            None,
            "provider timeout must leave the run live"
        );
        assert!(!parent.poll());
        let next = session.request(&test_request(), &parent, |_, _: &TestResult| {
            Ok::<(), String>(())
        });
        assert!(
            matches!(next, Err(PluginError::SessionClosed)),
            "stopped child must be reaped"
        );
        let mut independent = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &[],
                limits: session_limits(),
                cancel: &parent,
            },
            |_| Ok(()),
        )
        .expect("independent provider still starts under the original run token");
        let result = independent
            .request(&test_request(), &parent, |_, _: &TestResult| {
                Ok::<(), String>(())
            })
            .expect("independent request completes");
        assert_eq!(result.items, ["item-1"]);
        independent
            .shutdown()
            .expect("independent session closes normally");
    }

    #[cfg(unix)]
    /// Trace: FR-013-AC-5, FR-013-AC-6, TC-025.
    #[test]
    fn request_timeout_preserves_parent_cancellation_over_a_late_ready_reply() {
        let parent = Cancel::new();
        let executable = echo_fixture();
        let arguments = [OsString::from("delay-result"), OsString::from("210")];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &parent,
            },
            |_| Ok(()),
        )
        .expect("real delayed provider admitted");
        let mut received = false;
        let error = session
            .request_with_timeout(
                &test_request(),
                &parent,
                Duration::from_millis(200),
                |_, _: &TestResult| {
                    received = true;
                    parent.cancel(CancelCause::Requested);
                    Ok::<(), String>(())
                },
            )
            .expect_err("parent cancellation wins over a late ready frame and provider timeout");
        assert!(received, "the provider's actual result reaches validation");
        assert_eq!(parent.cause(), Some(CancelCause::Requested));
        assert!(
            matches!(error.primary_cause(), PluginError::Cancelled),
            "{error:?}"
        );
        let next = session.request(&test_request(), &Cancel::new(), |_, _: &TestResult| {
            Ok::<(), String>(())
        });
        assert!(
            matches!(next, Err(PluginError::SessionClosed)),
            "cancelled child must be reaped"
        );
    }

    /// A scratch tree holding the empty files and directories named, removed
    /// on drop.
    #[cfg(unix)]
    struct Tree(PathBuf);

    #[cfg(unix)]
    impl Tree {
        fn new(name: &str, directories: &[&str], files: &[&str]) -> Self {
            let root =
                std::env::temp_dir().join(format!("launcher-path-{}-{name}", std::process::id()));
            for directory in directories {
                std::fs::create_dir_all(root.join(directory)).expect("scratch directory");
            }
            for file in files {
                std::fs::write(root.join(file), b"").expect("scratch file");
            }
            Self(root)
        }

        /// The launcher chosen for a host in `host`, relative to the tree.
        fn launcher(&self, host: &str) -> PathBuf {
            super::launcher_path(&self.0.join(host))
                .strip_prefix(&self.0)
                .expect("a path inside the tree")
                .to_path_buf()
        }
    }

    #[cfg(unix)]
    impl Drop for Tree {
        fn drop(&mut self) {
            // Best effort: a leftover scratch tree does not change a result.
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_installed_sibling_launcher_takes_precedence() {
        let tree = Tree::new(
            "sibling",
            &["debug/deps"],
            &[
                "debug/.cargo-lock",
                "debug/fsl-plugin-launch",
                "debug/deps/fsl-plugin-launch",
            ],
        );
        assert_eq!(
            tree.launcher("debug/deps"),
            Path::new("debug/deps/fsl-plugin-launch")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cargo_deps_directory_uses_the_profile_launcher() {
        let tree = Tree::new("deps", &["debug/deps"], &["debug/.cargo-lock"]);
        assert_eq!(
            tree.launcher("debug/deps"),
            Path::new("debug/fsl-plugin-launch")
        );
        let plain = Tree::new("plain-deps", &["app/deps"], &[]);
        assert_eq!(
            plain.launcher("app/deps"),
            Path::new("app/deps/fsl-plugin-launch")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cargo_build_out_directory_uses_the_profile_launcher() {
        let tree = Tree::new(
            "out",
            &[
                "debug/build/pkg/hash/out",
                "debug/build/pkg/hash/fingerprint",
            ],
            &["debug/.cargo-lock"],
        );
        assert_eq!(
            tree.launcher("debug/build/pkg/hash/out"),
            Path::new("debug/fsl-plugin-launch")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_cargo_build_out_directory_keeps_the_sibling_launcher() {
        let host = "opt/build/fsl/1.0/out";
        let sibling = Path::new("opt/build/fsl/1.0/out/fsl-plugin-launch");
        // No Cargo marker, then each marker without the other.
        let bare = Tree::new("bare", &[host], &[]);
        assert_eq!(bare.launcher(host), sibling);
        let lock_only = Tree::new("lock-only", &[host], &["opt/.cargo-lock"]);
        assert_eq!(lock_only.launcher(host), sibling);
        let fingerprint_only = Tree::new(
            "fingerprint-only",
            &[host, "opt/build/fsl/1.0/fingerprint"],
            &[],
        );
        assert_eq!(fingerprint_only.launcher(host), sibling);
    }
}
