// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use filament_exact::StorageClass;

use super::*;

const RUN: [u8; 32] = [7; 32];

fn limits<'a>(
    deadline: Instant,
    cancel: &'a Cancel,
    storage: &'a StorageBudget,
) -> ChannelLimits<'a> {
    ChannelLimits {
        deadline,
        cancel,
        storage,
        admission_bytes: 32,
        terminal_bytes: 32,
    }
}

#[test]
fn worker_needs_acknowledgement_to_run_and_terminal_retains_its_lease() {
    for accept in [true, false] {
        let (parent, child) = UnixStream::pair().unwrap();
        let launches = AtomicUsize::new(0);
        let deadline = Instant::now() + Duration::from_secs(5);
        let cancel = Cancel::new();
        let storage = StorageBudget::new(StorageClass::Workspace, 64);
        thread::scope(|scope| {
            scope.spawn(|| {
                let cancel = Cancel::new();
                let storage = StorageBudget::new(StorageClass::Workspace, 64);
                let admitted = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
                    .admit(b"checked inventory");
                if !accept {
                    assert!(matches!(admitted, Err(ChannelError::Truncated)));
                    return;
                }
                let admitted = admitted.expect("the supervisor acknowledged exactly once");
                launches.fetch_add(1, Ordering::SeqCst);
                admitted.finish(b"opaque FSL outcome").unwrap();
            });

            let outcome = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
                .receive(|inventory| {
                    assert_eq!(inventory, b"checked inventory");
                    assert_eq!(launches.load(Ordering::SeqCst), 0);
                    accept
                });
            if accept {
                let terminal = outcome.unwrap();
                assert_eq!(terminal.bytes(), b"opaque FSL outcome");
                assert_eq!(storage.live(), terminal.bytes().len() as u64);
                drop(terminal);
                assert_eq!(storage.live(), 0);
            } else {
                assert!(matches!(outcome, Err(ChannelError::AdmissionRefused)));
            }
        });
        assert_eq!(launches.load(Ordering::SeqCst), usize::from(accept));
    }
}

#[test]
fn rejects_wrong_run_phase_size_and_truncation_before_admission() {
    for (raw, body, expected) in [
        (header([8; 32], Phase::Admission, 0), &b""[..], "frame"),
        (header(RUN, Phase::Terminal, 0), &b""[..], "frame"),
        (header(RUN, Phase::Admission, 33), &b""[..], "large"),
        (header(RUN, Phase::Admission, 2), &b"x"[..], "truncated"),
        (header(RUN, Phase::Admission, 1), &b"x"[..], "storage"),
    ] {
        let (parent, mut child) = UnixStream::pair().unwrap();
        child.write_all(&raw).unwrap();
        child.write_all(body).unwrap();
        child.shutdown(Shutdown::Write).unwrap();
        let cancel = Cancel::new();
        let storage = StorageBudget::new(
            StorageClass::Workspace,
            if expected == "storage" { 0 } else { 64 },
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(|_| panic!("a rejected frame cannot reach the admission callback"));
        assert!(matches!(
            (result, expected),
            (Err(ChannelError::Frame), "frame")
                | (Err(ChannelError::TooLarge), "large")
                | (Err(ChannelError::Truncated), "truncated")
                | (Err(ChannelError::Storage(_)), "storage")
        ));
        assert_eq!(storage.live(), 0);
    }
}

#[test]
fn rejects_duplicate_terminal_and_trailing_acknowledgement_bytes() {
    let (parent, child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    thread::scope(|scope| {
        scope.spawn(|| {
            let cancel = Cancel::new();
            let storage = StorageBudget::new(StorageClass::Workspace, 64);
            let mut channel = Channel {
                stream: child,
                run: RUN,
                limits: limits(deadline, &cancel, &storage),
            };
            channel.send(Phase::Admission, b"inventory").unwrap();
            channel.receive(Phase::Acknowledged).unwrap();
            channel.send(Phase::Terminal, b"one").unwrap();
            let _ = channel.send(Phase::Terminal, b"two");
        });
        let result =
            Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(|_| true);
        assert!(matches!(result, Err(ChannelError::Frame)));
        assert_eq!(storage.live(), 0);
    });

    let (mut parent, child) = UnixStream::pair().unwrap();
    parent
        .write_all(&header(RUN, Phase::Acknowledged, 0))
        .unwrap();
    parent.write_all(&[0]).unwrap();
    parent.shutdown(Shutdown::Write).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Worker::new(child, RUN, limits(deadline, &cancel, &storage)).admit(b"inventory");
    assert!(matches!(result, Err(ChannelError::Frame)));
}

#[test]
fn caller_stop_prevents_admission_or_terminal_publication() {
    let (parent, _child) = UnixStream::pair().unwrap();
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let result = Supervisor::new(parent, RUN, limits(Instant::now(), &cancel, &storage))
        .receive(|_| panic!("the original deadline has expired"));
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, _child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_millis(30);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
        .receive(|_| panic!("an idle peer cannot admit"));
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, mut child) = UnixStream::pair().unwrap();
    child.write_all(&header(RUN, Phase::Admission, 1)).unwrap();
    child.write_all(b"x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(|_| {
        cancel.cancel(CancelCause::Requested);
        true
    });
    assert!(matches!(
        result,
        Err(ChannelError::Cancelled(CancelCause::Requested))
    ));
    let mut acknowledgement = [0];
    assert_eq!(child.read(&mut acknowledgement).unwrap(), 0);
}
