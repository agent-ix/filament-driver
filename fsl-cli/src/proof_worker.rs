// SPDX-License-Identifier: AGPL-3.0-or-later
//! Private proof worker framing for the unique inherited end of a socket pair.
//! The launcher must keep both descriptors private to the two intended peers.
//! The proof supervisor retains the original budget and settles once (ADR-005 §9).

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use filament_exact::{Cancel, CancelCause, Stop, StorageBudget, StorageLease};
use fsl_foundation::stop_record::StopRecord;

#[cfg(target_os = "linux")]
pub(crate) mod proof_run;
#[cfg(target_os = "linux")]
pub(crate) mod stdio;

const MAGIC: [u8; 4] = *b"FPW3";
const HEADER_BYTES: usize = 77;
const POLL_INTERVAL: Duration = Duration::from_millis(25);
type Authorization = [u8; 32];
const UNAUTHORIZED: Authorization = [0; 32];

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Phase {
    Admission = 1,
    Acknowledged = 2,
    Terminal = 3,
    Bootstrap = 4,
    EarlyRefusal = 5,
    Custody = 6,
    CustodyAccepted = 7,
}

impl Phase {
    fn from_wire(value: u8) -> Option<Self> {
        [
            Self::Admission,
            Self::Acknowledged,
            Self::Terminal,
            Self::Bootstrap,
            Self::EarlyRefusal,
            Self::Custody,
            Self::CustodyAccepted,
        ]
        .into_iter()
        .find(|phase| *phase as u8 == value)
    }
}

struct FrameHeader {
    phase: Phase,
    authorization: Authorization,
    length: u64,
}

/// The original caller's budget and the maximum wire payload sizes.
pub(crate) struct ChannelLimits<'a> {
    pub(crate) deadline: Instant,
    pub(crate) cancel: &'a Cancel,
    /// Nonblocking poll of the authoritative proof owner's first stop.
    pub(crate) first_stop: &'a dyn Fn() -> Option<&'a StopRecord>,
    pub(crate) storage: &'a StorageBudget,
    pub(crate) bootstrap_bytes: usize,
    pub(crate) custody_bytes: usize,
    pub(crate) admission_bytes: usize,
    /// The maximum size of either kind of worker outcome.
    pub(crate) terminal_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ChannelError<'a> {
    #[error("the original proof owner stopped the private worker channel: {0:?}")]
    Stopped(&'a StopRecord),
    #[error("the private proof worker channel was cancelled: {0:?}")]
    Cancelled(CancelCause),
    #[error("the private proof worker channel reached the original deadline")]
    Deadline,
    #[error("the private proof worker sent an invalid frame")]
    Frame,
    #[error("the private proof worker closed an incomplete frame")]
    Truncated,
    #[error("the private proof worker exceeded its payload limit")]
    TooLarge,
    #[error("the private proof worker payload could not be retained: {0:?}")]
    Storage(Stop),
    #[error("the private proof worker payload allocation failed")]
    Allocation,
    #[error("the supervisor refused the admitted proof inventory")]
    AdmissionRefused,
    #[error("the supervisor refused custody of the original proof request")]
    CustodyRefused,
    #[error("the supervisor could not issue an admission authorization")]
    Authorization,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Opaque payload bytes leased until their receiver finishes using them.
pub(crate) struct Packet {
    bytes: Vec<u8>,
    _storage: StorageLease,
}

impl Packet {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

struct Channel<'a> {
    stream: UnixStream,
    run: [u8; 32],
    limits: ChannelLimits<'a>,
}

pub(crate) struct Supervisor<'a>(Channel<'a>);
pub(crate) struct Worker<'a>(Channel<'a>);
pub(crate) struct BootstrappedWorker<'a> {
    channel: Channel<'a>,
    bootstrap: Packet,
}
pub(crate) struct AcknowledgedWorker<'a> {
    channel: Channel<'a>,
    authorization: Authorization,
}

pub(crate) enum WorkerAdmission<'a, Inventory> {
    /// Opaque bytes that FSL may accept only as a pre-admission refusal.
    EarlyRefusal(Packet),
    Acknowledged(AcknowledgedSupervisor<'a, Inventory>),
}

pub(crate) struct AcknowledgedSupervisor<'a, Inventory> {
    channel: Channel<'a>,
    authorization: Authorization,
    inventory: Inventory,
}

impl<'a> Supervisor<'a> {
    /// Use the launcher-provided peer of the inherited worker endpoint.
    /// The association selects the original request and run; authentication
    /// comes from possession of the private connected endpoint.
    pub(crate) fn new(stream: UnixStream, run: [u8; 32], limits: ChannelLimits<'a>) -> Self {
        stream
            .set_nonblocking(true)
            .expect("private worker socket supports nonblocking mode");
        Self(Channel {
            stream,
            run,
            limits,
        })
    }

    /// Send the original controls as one bounded frame and await admission
    /// or an early refusal. The private launcher supplies a fresh,
    /// unpredictable OS token only after the inventory has been accepted.
    #[cfg(test)]
    pub(crate) fn receive<Inventory>(
        self,
        bootstrap: &[u8],
        accept_admission: impl FnOnce(&[u8]) -> Option<Inventory>,
        issue_authorization: impl FnOnce() -> io::Result<Authorization>,
    ) -> Result<WorkerAdmission<'a, Inventory>, ChannelError<'a>> {
        let mut channel = self.0;
        channel.send(Phase::Bootstrap, UNAUTHORIZED, bootstrap)?;
        Self::receive_admission(
            channel,
            |packet| accept_admission(packet.bytes()),
            issue_authorization,
        )
    }

    /// Accept the bounded input the worker acquired before authorizing
    /// dependent reads, provider startup, or native proof admission.
    pub(crate) fn receive_owned<Inventory>(
        self,
        bootstrap: &[u8],
        accept_custody: impl FnOnce(&[u8]) -> Option<u64>,
        accept_admission: impl FnOnce(Packet, Packet) -> Option<Inventory>,
        issue_authorization: impl FnOnce() -> io::Result<Authorization>,
    ) -> Result<WorkerAdmission<'a, Inventory>, ChannelError<'a>> {
        let mut channel = self.0;
        channel.send(Phase::Bootstrap, UNAUTHORIZED, bootstrap)?;
        let header = channel.receive_header()?;
        let custody = match header.phase {
            Phase::Custody => channel.receive_payload(header, Some(UNAUTHORIZED))?.0,
            Phase::EarlyRefusal => return Self::receive_early(channel, header),
            _ => return Err(ChannelError::Frame),
        };
        let deadline = accept_custody(custody.bytes());
        channel.remaining()?;
        let deadline = deadline.ok_or(ChannelError::CustodyRefused)?;
        channel.send(
            Phase::CustodyAccepted,
            UNAUTHORIZED,
            &deadline.to_be_bytes(),
        )?;
        Self::receive_admission(
            channel,
            |packet| accept_admission(custody, packet),
            issue_authorization,
        )
    }

    fn receive_admission<Inventory>(
        mut channel: Channel<'a>,
        accept_admission: impl FnOnce(Packet) -> Option<Inventory>,
        issue_authorization: impl FnOnce() -> io::Result<Authorization>,
    ) -> Result<WorkerAdmission<'a, Inventory>, ChannelError<'a>> {
        let header = channel.receive_header()?;
        let admission = match header.phase {
            Phase::EarlyRefusal => return Self::receive_early(channel, header),
            Phase::Admission => channel.receive_payload(header, Some(UNAUTHORIZED))?.0,
            _ => return Err(ChannelError::Frame),
        };
        channel.remaining()?;
        let inventory = accept_admission(admission);
        channel.remaining()?;
        let inventory = inventory.ok_or(ChannelError::AdmissionRefused)?;
        let authorization = issue_authorization();
        channel.remaining()?;
        let authorization = authorization?;
        if authorization == UNAUTHORIZED {
            return Err(ChannelError::Authorization);
        }
        channel.send(Phase::Acknowledged, authorization, &[])?;
        channel.stream.shutdown(Shutdown::Write)?;
        Ok(WorkerAdmission::Acknowledged(AcknowledgedSupervisor {
            channel,
            authorization,
            inventory,
        }))
    }

    fn receive_early<Inventory>(
        mut channel: Channel<'a>,
        header: FrameHeader,
    ) -> Result<WorkerAdmission<'a, Inventory>, ChannelError<'a>> {
        let (refusal, _) = channel.receive_payload(header, Some(UNAUTHORIZED))?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(WorkerAdmission::EarlyRefusal(refusal))
    }
}

impl<'a, Inventory> AcknowledgedSupervisor<'a, Inventory> {
    /// Keep the exact accepted inventory for settlement even when receiving
    /// the worker's terminal outcome fails after acknowledgement.
    pub(crate) fn receive_terminal(self) -> (Inventory, Result<Packet, ChannelError<'a>>) {
        let Self {
            mut channel,
            authorization,
            inventory,
        } = self;
        let terminal = channel
            .receive(Phase::Terminal, Some(authorization))
            .and_then(|(packet, _)| {
                channel.require_eof()?;
                channel.remaining()?;
                Ok(packet)
            });
        (inventory, terminal)
    }
}

impl<'a> Worker<'a> {
    /// Use only the endpoint inherited from the same-binary proof launcher.
    pub(crate) fn new(stream: UnixStream, run: [u8; 32], limits: ChannelLimits<'a>) -> Self {
        stream
            .set_nonblocking(true)
            .expect("private worker socket supports nonblocking mode");
        Self(Channel {
            stream,
            run,
            limits,
        })
    }

    /// Receive the supervisor's original controls before opening or admitting
    /// the request. The caller decodes the controls from the leased bytes.
    pub(crate) fn receive_bootstrap(self) -> Result<BootstrappedWorker<'a>, ChannelError<'a>> {
        let mut channel = self.0;
        let (bootstrap, _) = channel.receive(Phase::Bootstrap, Some(UNAUTHORIZED))?;
        channel.remaining()?;
        Ok(BootstrappedWorker { channel, bootstrap })
    }
}

impl<'a> BootstrappedWorker<'a> {
    pub(crate) fn bootstrap(&self) -> &[u8] {
        self.bootstrap.bytes()
    }

    /// Deliver the retained request and wait for the supervisor's effective
    /// absolute deadline before taking any action selected by those bytes.
    pub(crate) fn announce_request(&mut self, request: &[u8]) -> Result<u64, ChannelError<'a>> {
        self.channel.send(Phase::Custody, UNAUTHORIZED, request)?;
        let (packet, _) = self
            .channel
            .receive(Phase::CustodyAccepted, Some(UNAUTHORIZED))?;
        let bytes = packet.bytes().try_into().map_err(|_| ChannelError::Frame)?;
        Ok(u64::from_be_bytes(bytes))
    }

    /// Replace the fixed bootstrap allowance with the admitted run controls.
    #[cfg(target_os = "linux")]
    pub(crate) fn bind<'run>(self, limits: ChannelLimits<'run>) -> BootstrappedWorker<'run> {
        BootstrappedWorker {
            channel: Channel {
                stream: self.channel.stream,
                run: self.channel.run,
                limits,
            },
            bootstrap: self.bootstrap,
        }
    }

    /// Await the supervisor's acknowledgement before continuing native prove.
    #[cfg(test)]
    pub(crate) fn admit(
        self,
        inventory: &[u8],
    ) -> Result<AcknowledgedWorker<'a>, ChannelError<'a>> {
        self.admit_parts(&[inventory])
    }

    pub(crate) fn admit_parts(
        self,
        inventory: &[&[u8]],
    ) -> Result<AcknowledgedWorker<'a>, ChannelError<'a>> {
        let Self {
            mut channel,
            bootstrap,
        } = self;
        drop(bootstrap);
        channel.send_parts(Phase::Admission, UNAUTHORIZED, inventory)?;
        let (_, authorization) = channel.receive(Phase::Acknowledged, None)?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(AcknowledgedWorker {
            channel,
            authorization,
        })
    }

    /// Return the bytes of an FSL refusal when the request could not be opened
    /// or admitted. This path consumes the worker without an acknowledgement.
    #[cfg(test)]
    pub(crate) fn refuse(self, refusal: &[u8]) -> Result<(), ChannelError<'a>> {
        self.refuse_parts(&[refusal])
    }

    pub(crate) fn refuse_parts(self, refusal: &[&[u8]]) -> Result<(), ChannelError<'a>> {
        let Self {
            mut channel,
            bootstrap,
        } = self;
        drop(bootstrap);
        channel.send_terminal_parts(Phase::EarlyRefusal, UNAUTHORIZED, refusal)
    }
}

impl<'a> AcknowledgedWorker<'a> {
    /// Send the one terminal outcome emitted by FSL, then close the write side.
    #[cfg(test)]
    pub(crate) fn finish(self, terminal: &[u8]) -> Result<(), ChannelError<'a>> {
        self.finish_parts(&[terminal])
    }

    pub(crate) fn finish_parts(self, terminal: &[&[u8]]) -> Result<(), ChannelError<'a>> {
        let mut channel = self.channel;
        channel.send_terminal_parts(Phase::Terminal, self.authorization, terminal)
    }
}

impl<'a> Channel<'a> {
    fn remaining(&self) -> Result<Duration, ChannelError<'a>> {
        self.limits.cancel.poll();
        if let Some(stop) = (self.limits.first_stop)() {
            return Err(ChannelError::Stopped(stop));
        }
        if let Some(cause) = self.limits.cancel.cause() {
            return Err(ChannelError::Cancelled(cause));
        }
        let remaining = self
            .limits
            .deadline
            .saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ChannelError::Deadline);
        }
        Ok(remaining.min(POLL_INTERVAL))
    }

    fn limit(&self, phase: Phase) -> usize {
        match phase {
            Phase::Bootstrap => self.limits.bootstrap_bytes,
            Phase::Custody => self.limits.custody_bytes,
            Phase::CustodyAccepted => 8,
            Phase::Admission => self.limits.admission_bytes,
            Phase::Acknowledged => 0,
            Phase::Terminal | Phase::EarlyRefusal => self.limits.terminal_bytes,
        }
    }

    fn send(
        &mut self,
        phase: Phase,
        authorization: Authorization,
        bytes: &[u8],
    ) -> Result<(), ChannelError<'a>> {
        self.send_parts(phase, authorization, &[bytes])
    }

    fn send_parts(
        &mut self,
        phase: Phase,
        authorization: Authorization,
        parts: &[&[u8]],
    ) -> Result<(), ChannelError<'a>> {
        self.remaining()?;
        let length = parts.iter().try_fold(0_usize, |size, bytes| {
            size.checked_add(bytes.len()).ok_or(ChannelError::TooLarge)
        })?;
        if length > self.limit(phase) {
            return Err(ChannelError::TooLarge);
        }
        let length = u64::try_from(length).map_err(|_| ChannelError::TooLarge)?;
        self.write_all(&header(self.run, phase, authorization, length))?;
        for bytes in parts {
            self.write_all(bytes)?;
        }
        Ok(())
    }

    fn send_terminal_parts(
        &mut self,
        phase: Phase,
        authorization: Authorization,
        parts: &[&[u8]],
    ) -> Result<(), ChannelError<'a>> {
        self.send_parts(phase, authorization, parts)?;
        self.stream.shutdown(Shutdown::Write)?;
        self.remaining()?;
        Ok(())
    }

    fn receive(
        &mut self,
        phase: Phase,
        expected_authorization: Option<Authorization>,
    ) -> Result<(Packet, Authorization), ChannelError<'a>> {
        let header = self.receive_header()?;
        if header.phase != phase {
            return Err(ChannelError::Frame);
        }
        self.receive_payload(header, expected_authorization)
    }

    fn receive_header(&mut self) -> Result<FrameHeader, ChannelError<'a>> {
        let mut header = [0; HEADER_BYTES];
        self.read_exact(&mut header)?;
        if header[..4] != MAGIC || header[4..36] != self.run {
            return Err(ChannelError::Frame);
        }
        Ok(FrameHeader {
            phase: Phase::from_wire(header[36]).ok_or(ChannelError::Frame)?,
            authorization: header[37..69]
                .try_into()
                .expect("fixed authorization field"),
            length: u64::from_be_bytes(header[69..].try_into().expect("fixed frame header")),
        })
    }

    fn receive_payload(
        &mut self,
        header: FrameHeader,
        expected_authorization: Option<Authorization>,
    ) -> Result<(Packet, Authorization), ChannelError<'a>> {
        let FrameHeader {
            phase,
            authorization,
            length,
        } = header;
        if !expected_authorization.map_or_else(
            || authorization != UNAUTHORIZED,
            |expected| authorization == expected,
        ) {
            return Err(ChannelError::Frame);
        }
        let size = usize::try_from(length).map_err(|_| ChannelError::TooLarge)?;
        if size > self.limit(phase) {
            return Err(ChannelError::TooLarge);
        }
        self.remaining()?;
        let storage = self.limits.storage.reserve(length);
        self.remaining()?;
        let storage = storage.map_err(ChannelError::Storage)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| ChannelError::Allocation)?;
        let mut chunk = [0; 8192];
        while bytes.len() < size {
            let count = (size - bytes.len()).min(chunk.len());
            self.read_exact(&mut chunk[..count])?;
            bytes.extend_from_slice(&chunk[..count]);
        }
        Ok((
            Packet {
                bytes,
                _storage: storage,
            },
            authorization,
        ))
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, ChannelError<'a>> {
        loop {
            self.remaining()?;
            let result = self.stream.read(bytes);
            match result {
                Ok(count) => return Ok(count),
                Err(error) if retry(&error) => thread::sleep(POLL_INTERVAL),
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn read_exact(&mut self, mut bytes: &mut [u8]) -> Result<(), ChannelError<'a>> {
        while !bytes.is_empty() {
            let count = self.read(bytes)?;
            if count == 0 {
                return Err(ChannelError::Truncated);
            }
            bytes = &mut bytes[count..];
        }
        Ok(())
    }

    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), ChannelError<'a>> {
        while !bytes.is_empty() {
            self.remaining()?;
            let result = self.stream.write(bytes);
            match result {
                Ok(0) => return Err(ChannelError::Truncated),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if retry(&error) => thread::sleep(POLL_INTERVAL),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn require_eof(&mut self) -> Result<(), ChannelError<'a>> {
        if self.read(&mut [0])? != 0 {
            return Err(ChannelError::Frame);
        }
        Ok(())
    }
}

fn header(
    run: [u8; 32],
    phase: Phase,
    authorization: Authorization,
    length: u64,
) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..4].copy_from_slice(&MAGIC);
    header[4..36].copy_from_slice(&run);
    header[36] = phase as u8;
    header[37..69].copy_from_slice(&authorization);
    header[69..].copy_from_slice(&length.to_be_bytes());
    header
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

#[cfg(test)]
mod tests;
