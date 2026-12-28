// SPDX-License-Identifier: AGPL-3.0-or-later
//! Adopt the Linux proof worker's launcher-provided endpoint.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use rustix::io::fcntl_dupfd_cloexec;
use rustix::net::{getpeername, sockopt, AddressFamily, SocketType};

/// Call during private worker entry, before any reads from stdin or tool
/// launches. Only the close-on-exec duplicate keeps the socket connected.
/// The original stdin is replaced with `/dev/null` and output stays captured.
pub(crate) fn adopt_stdin() -> io::Result<UnixStream> {
    let stream = duplicate_connected_stream(io::stdin().as_fd())?;
    rustix::stdio::dup2_stdin(File::open("/dev/null")?)?;
    Ok(stream)
}

fn duplicate_connected_stream(fd: BorrowedFd<'_>) -> io::Result<UnixStream> {
    // The private descriptor must be above stdin, stdout and stderr.
    let owned = fcntl_dupfd_cloexec(fd, 3)?;
    if sockopt::socket_type(&owned)? != SocketType::STREAM
        || !getpeername(&owned)?.is_some_and(|peer| peer.address_family() == AddressFamily::UNIX)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the proof worker endpoint must be a connected Unix stream",
        ));
    }
    Ok(UnixStream::from(owned))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    use rustix::io::{fcntl_getfd, FdFlags};
    use rustix::net::{socket_with, SocketFlags};

    use super::*;

    #[test]
    fn connected_socket_is_duplicated_close_on_exec() {
        let (original, mut peer) = UnixStream::pair().unwrap();
        let mut adopted = duplicate_connected_stream(original.as_fd()).unwrap();
        assert!(fcntl_getfd(&adopted).unwrap().contains(FdFlags::CLOEXEC));
        drop(original);

        adopted
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        peer.write_all(b"proof").unwrap();
        let mut bytes = [0; 5];
        adopted.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"proof");
    }

    #[test]
    fn rejects_descriptors_without_a_connected_unix_stream() {
        let null = File::open("/dev/null").unwrap();
        assert!(duplicate_connected_stream(null.as_fd()).is_err());

        let (datagram, _peer) = UnixDatagram::pair().unwrap();
        assert!(duplicate_connected_stream(datagram.as_fd()).is_err());

        let unconnected = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        assert!(duplicate_connected_stream(unconnected.as_fd()).is_err());
    }
}
