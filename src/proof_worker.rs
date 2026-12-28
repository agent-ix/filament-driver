// SPDX-License-Identifier: AGPL-3.0-or-later
//! Private proof worker framing for the unique inherited end of a socket pair.
//! The launcher must keep both descriptors private to the two intended peers.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use filament_exact::{Cancel, CancelCause, Stop, StorageBudget, StorageLease};
use fsl_foundation::stop_record::StopRecord;

const MAGIC: [u8; 4] = *b"FPW2";
const HEADER_BYTES: usize = 77;
const POLL_INTERVAL: Duration = Duration::from_millis(25);
type Authorization = [u8; 32];
const UNAUTHORIZED: Authorization = [0; 32];

#[derive(Clone, Copy)]
#[repr(u8)]
enum Phase {
    Admission = 1,
    Acknowledged = 2,
    Terminal = 3,
}

/// The original caller's budget and the two maximum wire payload sizes.
pub(crate) struct ChannelLimits<'a> {
    pub(crate) deadline: Instant,
    pub(crate) cancel: &'a Cancel,
    /// Nonblocking poll of the authoritative proof owner's first stop.
    pub(crate) first_stop: &'a dyn Fn() -> Option<&'a StopRecord>,
    pub(crate) storage: &'a StorageBudget,
    pub(crate) admission_bytes: usize,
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
    #[error("the supervisor could not issue an admission authorization")]
    Authorization,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Opaque terminal bytes. The receiver keeps the storage lease through FSL's
/// strict outcome decode.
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
pub(crate) struct AcknowledgedWorker<'a> {
    channel: Channel<'a>,
    authorization: Authorization,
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

    /// The private launcher supplies a fresh, unpredictable token from the OS.
    /// The token source is called only after the inventory has been accepted.
    pub(crate) fn receive(
        self,
        accept_admission: impl FnOnce(&[u8]) -> bool,
        issue_authorization: impl FnOnce() -> io::Result<Authorization>,
    ) -> Result<Packet, ChannelError<'a>> {
        let mut channel = self.0;
        let (admission, _) = channel.receive(Phase::Admission, Some(UNAUTHORIZED))?;
        channel.remaining()?;
        let accepted = accept_admission(admission.bytes());
        channel.remaining()?;
        if !accepted {
            return Err(ChannelError::AdmissionRefused);
        }
        drop(admission);
        let authorization = issue_authorization();
        channel.remaining()?;
        let authorization = authorization?;
        if authorization == UNAUTHORIZED {
            return Err(ChannelError::Authorization);
        }
        channel.send(Phase::Acknowledged, authorization, &[])?;
        channel.stream.shutdown(Shutdown::Write)?;
        let (terminal, _) = channel.receive(Phase::Terminal, Some(authorization))?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(terminal)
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

    /// Await the supervisor's acknowledgement before continuing native prove.
    pub(crate) fn admit(
        self,
        inventory: &[u8],
    ) -> Result<AcknowledgedWorker<'a>, ChannelError<'a>> {
        let mut channel = self.0;
        channel.send(Phase::Admission, UNAUTHORIZED, inventory)?;
        let (_, authorization) = channel.receive(Phase::Acknowledged, None)?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(AcknowledgedWorker {
            channel,
            authorization,
        })
    }
}

impl<'a> AcknowledgedWorker<'a> {
    /// Send the one terminal outcome emitted by FSL, then close the write side.
    pub(crate) fn finish(self, terminal: &[u8]) -> Result<(), ChannelError<'a>> {
        let mut channel = self.channel;
        channel.send(Phase::Terminal, self.authorization, terminal)?;
        channel.stream.shutdown(Shutdown::Write)?;
        channel.remaining()?;
        Ok(())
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
            Phase::Admission => self.limits.admission_bytes,
            Phase::Acknowledged => 0,
            Phase::Terminal => self.limits.terminal_bytes,
        }
    }

    fn send(
        &mut self,
        phase: Phase,
        authorization: Authorization,
        bytes: &[u8],
    ) -> Result<(), ChannelError<'a>> {
        self.remaining()?;
        if bytes.len() > self.limit(phase) {
            return Err(ChannelError::TooLarge);
        }
        let length = u64::try_from(bytes.len()).map_err(|_| ChannelError::TooLarge)?;
        self.write_all(&header(self.run, phase, authorization, length))?;
        self.write_all(bytes)?;
        Ok(())
    }

    fn receive(
        &mut self,
        phase: Phase,
        expected_authorization: Option<Authorization>,
    ) -> Result<(Packet, Authorization), ChannelError<'a>> {
        let mut header = [0; HEADER_BYTES];
        self.read_exact(&mut header)?;
        if header[..4] != MAGIC || header[4..36] != self.run || header[36] != phase as u8 {
            return Err(ChannelError::Frame);
        }
        let authorization = header[37..69]
            .try_into()
            .expect("fixed authorization field");
        if !expected_authorization.map_or_else(
            || authorization != UNAUTHORIZED,
            |expected| authorization == expected,
        ) {
            return Err(ChannelError::Frame);
        }
        let length = u64::from_be_bytes(header[69..].try_into().expect("fixed frame header"));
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
