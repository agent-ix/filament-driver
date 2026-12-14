// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canonical framing and wire types for ADR-029 PL-2 through PL-7.
//!
//! The crate owns the process-facing plugin boundary outside the checked core.
//! FR-331 bodies remain caller-typed; this crate does not define a second
//! provider schema or settlement vocabulary.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use filament_process_runner::managed::{
    spawn_process_group, ChildWrapper, ProcessTree, CLEANUP_LIMIT as WORKER_CLEANUP_LIMIT,
};
use ix_trace_rs::implements;

use filament_canonical::{to_vec, Limits};
use filament_exact::{Cancel, CancelCause};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// The sole protocol identity accepted by ADR-029 PL-4.
pub const PROTOCOL: &str = "filament.plugin-wire/v1";

/// The exit status of the Unix resource-limit launcher when replacing itself
/// with the provider fails. Its stderr then starts with
/// [`LAUNCH_EXEC_FAILURE_PREFIX`] and the operating-system error number.
#[doc(hidden)]
pub const LAUNCH_EXEC_FAILURE_STATUS: i32 = 127;

/// The stderr line prefix of a launcher whose exec of the provider failed.
#[doc(hidden)]
pub const LAUNCH_EXEC_FAILURE_PREFIX: &str = "fsl-plugin-launch: exec failed: os error ";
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

/// `error` with its primary cause replaced by the provider's spawn failure
/// when the resource-limit launcher reported that its exec of `executable`
/// failed: it exited with [`LAUNCH_EXEC_FAILURE_STATUS`] before the hello and
/// its stderr starts with [`LAUNCH_EXEC_FAILURE_PREFIX`] and an error number.
fn launcher_exec_failure<A, V, F>(
    error: PluginError<A, V, F>,
    executable: &Path,
) -> PluginError<A, V, F> {
    let PluginError::WithDiagnostics { cause, stderr, .. } = &error else {
        return error;
    };
    let exited = match cause.as_ref() {
        PluginError::Exited(status) => status.code() == Some(LAUNCH_EXEC_FAILURE_STATUS),
        PluginError::MissingFrame => true,
        _ => false,
    };
    let code = std::str::from_utf8(stderr)
        .ok()
        .and_then(|text| text.strip_prefix(LAUNCH_EXEC_FAILURE_PREFIX))
        .and_then(|rest| rest.lines().next())
        .and_then(|code| code.parse::<i32>().ok());
    match code {
        Some(code) if exited && cfg!(unix) => error.replace_primary_cause(PluginError::from_spawn(
            executable,
            io::Error::from_raw_os_error(code),
        )),
        _ => error,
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
    #[implements("FR-013-AC-1", "FR-013-AC-2")]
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
        // A provider path that cannot be read fails with the operating system's
        // reason for that path, before any launcher starts.
        std::fs::metadata(start.executable)
            .map_err(|error| PluginError::from_spawn(start.executable, error))?;
        let mut command = provider_command(start.executable, start.limits)
            .map_err(|error| PluginError::from_spawn(start.executable, error))?;
        command
            .args(start.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // On Unix the program is the resource-limit launcher, not the provider:
        // a launch failure names the file that could not be started.
        let program = PathBuf::from(command.get_program());
        let mut child = spawn_process_group(command)
            .map_err(|error| PluginError::from_spawn(&program, error))?;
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
            Err(cause) => Err(launcher_exec_failure(
                session.abort(cause),
                start.executable,
            )),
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
                return Err(frame_or_exit_error(child, error, eof_grace, Some(cancel))?);
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(eof_error(child, eof_grace, Some(cancel))?);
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
                )?);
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
                return Err(frame_or_exit_error(child, error, exit_grace, Some(cancel))?);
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
        /// The program the host could not start: the caller's executable, or
        /// on Unix the resource-limit launcher that replaces itself with it.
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
#[path = "tests.rs"]
mod tests;
