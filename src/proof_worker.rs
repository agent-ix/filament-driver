// SPDX-License-Identifier: AGPL-3.0-or-later
//! Private proof worker framing for the unique inherited end of a socket pair.
//! The launcher must keep both descriptors private to the two intended peers.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use filament_exact::{Cancel, CancelCause, Stop, StorageBudget, StorageLease};

const MAGIC: [u8; 4] = *b"FPW1";
const HEADER_BYTES: usize = 45;
const POLL_INTERVAL: Duration = Duration::from_millis(25);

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
    pub(crate) storage: &'a StorageBudget,
    pub(crate) admission_bytes: usize,
    pub(crate) terminal_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ChannelError {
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
pub(crate) struct AcknowledgedWorker<'a>(Channel<'a>);

impl<'a> Supervisor<'a> {
    /// Use the launcher-provided peer of the inherited worker endpoint.
    /// The association selects the original request and run; authentication
    /// comes from possession of the private connected endpoint.
    pub(crate) fn new(stream: UnixStream, run: [u8; 32], limits: ChannelLimits<'a>) -> Self {
        Self(Channel {
            stream,
            run,
            limits,
        })
    }

    pub(crate) fn receive(
        self,
        accept_admission: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Packet, ChannelError> {
        let mut channel = self.0;
        let admission = channel.receive(Phase::Admission)?;
        channel.remaining()?;
        let accepted = accept_admission(admission.bytes());
        channel.remaining()?;
        if !accepted {
            return Err(ChannelError::AdmissionRefused);
        }
        drop(admission);
        channel.send(Phase::Acknowledged, &[])?;
        channel.stream.shutdown(Shutdown::Write)?;
        let terminal = channel.receive(Phase::Terminal)?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(terminal)
    }
}

impl<'a> Worker<'a> {
    /// Use only the endpoint inherited from the same-binary proof launcher.
    pub(crate) fn new(stream: UnixStream, run: [u8; 32], limits: ChannelLimits<'a>) -> Self {
        Self(Channel {
            stream,
            run,
            limits,
        })
    }

    /// Await the supervisor's acknowledgement before continuing native prove.
    pub(crate) fn admit(self, inventory: &[u8]) -> Result<AcknowledgedWorker<'a>, ChannelError> {
        let mut channel = self.0;
        channel.send(Phase::Admission, inventory)?;
        channel.receive(Phase::Acknowledged)?;
        channel.require_eof()?;
        channel.remaining()?;
        Ok(AcknowledgedWorker(channel))
    }
}

impl AcknowledgedWorker<'_> {
    /// Send the one terminal outcome emitted by FSL, then close the write side.
    pub(crate) fn finish(self, terminal: &[u8]) -> Result<(), ChannelError> {
        let mut channel = self.0;
        channel.send(Phase::Terminal, terminal)?;
        channel.stream.shutdown(Shutdown::Write)?;
        Ok(())
    }
}

impl Channel<'_> {
    fn remaining(&self) -> Result<Duration, ChannelError> {
        self.limits.cancel.poll();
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

    fn send(&mut self, phase: Phase, bytes: &[u8]) -> Result<(), ChannelError> {
        if bytes.len() > self.limit(phase) {
            return Err(ChannelError::TooLarge);
        }
        let length = u64::try_from(bytes.len()).map_err(|_| ChannelError::TooLarge)?;
        self.write_all(&header(self.run, phase, length))?;
        self.write_all(bytes)?;
        Ok(())
    }

    fn receive(&mut self, phase: Phase) -> Result<Packet, ChannelError> {
        let mut header = [0; HEADER_BYTES];
        self.read_exact(&mut header)?;
        if header[..4] != MAGIC || header[4..36] != self.run || header[36] != phase as u8 {
            return Err(ChannelError::Frame);
        }
        let length = u64::from_be_bytes(header[37..].try_into().expect("fixed frame header"));
        let size = usize::try_from(length).map_err(|_| ChannelError::TooLarge)?;
        if size > self.limit(phase) {
            return Err(ChannelError::TooLarge);
        }
        self.remaining()?;
        let storage = self
            .limits
            .storage
            .reserve(length)
            .map_err(ChannelError::Storage)?;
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
        Ok(Packet {
            bytes,
            _storage: storage,
        })
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, ChannelError> {
        loop {
            self.stream.set_read_timeout(Some(self.remaining()?))?;
            match self.stream.read(bytes) {
                Ok(count) => return Ok(count),
                Err(error) if retry(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn read_exact(&mut self, mut bytes: &mut [u8]) -> Result<(), ChannelError> {
        while !bytes.is_empty() {
            let count = self.read(bytes)?;
            if count == 0 {
                return Err(ChannelError::Truncated);
            }
            bytes = &mut bytes[count..];
        }
        Ok(())
    }

    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), ChannelError> {
        while !bytes.is_empty() {
            self.stream.set_write_timeout(Some(self.remaining()?))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(ChannelError::Truncated),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if retry(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn require_eof(&mut self) -> Result<(), ChannelError> {
        if self.read(&mut [0])? != 0 {
            return Err(ChannelError::Frame);
        }
        Ok(())
    }
}

fn header(run: [u8; 32], phase: Phase, length: u64) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..4].copy_from_slice(&MAGIC);
    header[4..36].copy_from_slice(&run);
    header[36] = phase as u8;
    header[37..].copy_from_slice(&length.to_be_bytes());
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
