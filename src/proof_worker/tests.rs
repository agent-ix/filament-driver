// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use filament_exact::StorageClass;

use super::*;

const RUN: [u8; 32] = [7; 32];
const TOKEN: Authorization = [6; 32];

fn limits<'a>(
    deadline: Instant,
    cancel: &'a Cancel,
    storage: &'a StorageBudget,
) -> ChannelLimits<'a> {
    ChannelLimits {
        deadline,
        cancel,
        first_stop: &|| None,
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

            let accepted = Cell::new(false);
            let outcome = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
                .receive(
                    |inventory| {
                        assert_eq!(inventory, b"checked inventory");
                        assert_eq!(launches.load(Ordering::SeqCst), 0);
                        accepted.set(accept);
                        accept
                    },
                    || {
                        assert!(accepted.get());
                        Ok(TOKEN)
                    },
                );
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
        (
            header([8; 32], Phase::Admission, UNAUTHORIZED, 0),
            &b""[..],
            "frame",
        ),
        (header(RUN, Phase::Terminal, TOKEN, 0), &b""[..], "frame"),
        (
            header(RUN, Phase::Admission, UNAUTHORIZED, 33),
            &b""[..],
            "large",
        ),
        (
            header(RUN, Phase::Admission, UNAUTHORIZED, 2),
            &b"x"[..],
            "truncated",
        ),
        (
            header(RUN, Phase::Admission, UNAUTHORIZED, 1),
            &b"x"[..],
            "storage",
        ),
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
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
            |_| panic!("a rejected frame cannot reach the admission callback"),
            || panic!("a rejected frame cannot obtain authorization"),
        );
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
            channel
                .send(Phase::Admission, UNAUTHORIZED, b"inventory")
                .unwrap();
            let (_, token) = channel.receive(Phase::Acknowledged, None).unwrap();
            channel.send(Phase::Terminal, token, b"one").unwrap();
            let _ = channel.send(Phase::Terminal, token, b"two");
        });
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(|_| true, || Ok(TOKEN));
        assert!(matches!(result, Err(ChannelError::Frame)));
        assert_eq!(storage.live(), 0);
    });

    let (mut parent, child) = UnixStream::pair().unwrap();
    parent
        .write_all(&header(RUN, Phase::Acknowledged, TOKEN, 0))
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
    let result = Supervisor::new(parent, RUN, limits(Instant::now(), &cancel, &storage)).receive(
        |_| panic!("the original deadline has expired"),
        || Ok(TOKEN),
    );
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, _child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_millis(30);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
        .receive(|_| panic!("an idle peer cannot admit"), || Ok(TOKEN));
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, mut child) = UnixStream::pair().unwrap();
    child
        .write_all(&header(RUN, Phase::Admission, UNAUTHORIZED, 1))
        .unwrap();
    child.write_all(b"x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
        |_| {
            cancel.cancel(CancelCause::Requested);
            true
        },
        || panic!("cancellation before acknowledgment prevents token issue"),
    );
    assert!(matches!(
        result,
        Err(ChannelError::Cancelled(CancelCause::Requested))
    ));
    let mut acknowledgement = [0];
    assert_eq!(child.read(&mut acknowledgement).unwrap(), 0);
}

#[test]
fn a_terminal_buffered_before_ack_cannot_supply_its_authorization() {
    for early_token in [UNAUTHORIZED, [8; 32]] {
        let (parent, mut child) = UnixStream::pair().unwrap();
        child
            .write_all(&header(RUN, Phase::Admission, UNAUTHORIZED, 1))
            .unwrap();
        child.write_all(b"x").unwrap();
        child
            .write_all(&header(RUN, Phase::Terminal, early_token, 1))
            .unwrap();
        child.write_all(b"y").unwrap();
        child.shutdown(Shutdown::Write).unwrap();

        let cancel = Cancel::new();
        let storage = StorageBudget::new(StorageClass::Workspace, 64);
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(|inventory| inventory == b"x", || Ok(TOKEN));
        assert!(matches!(result, Err(ChannelError::Frame)));
        assert_eq!(storage.live(), 0);
    }
}

#[test]
fn worker_rejects_acknowledgement_without_a_token() {
    let (mut parent, child) = UnixStream::pair().unwrap();
    parent
        .write_all(&header(RUN, Phase::Acknowledged, UNAUTHORIZED, 0))
        .unwrap();
    parent.shutdown(Shutdown::Write).unwrap();
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Worker::new(child, RUN, limits(deadline, &cancel, &storage)).admit(b"inventory");
    assert!(matches!(result, Err(ChannelError::Frame)));
}

#[test]
fn first_non_clock_stop_wins_with_terminal_payload_in_flight() {
    let (parent, child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let original = StopRecord::search_limit("model_check.max_transitions", 12, 13);
    let latched = Cell::new(false);
    let poll_stop = || {
        if storage.live() == 2 {
            latched.set(true);
        }
        latched.get().then_some(&original)
    };

    thread::scope(|scope| {
        scope.spawn(|| {
            let cancel = Cancel::new();
            let storage = StorageBudget::new(StorageClass::Workspace, 64);
            let mut worker = Channel {
                stream: child,
                run: RUN,
                limits: limits(deadline, &cancel, &storage),
            };
            worker.send(Phase::Admission, UNAUTHORIZED, b"x").unwrap();
            let (_, token) = worker.receive(Phase::Acknowledged, None).unwrap();
            worker.require_eof().unwrap();
            let mut partial = header(RUN, Phase::Terminal, token, 2).to_vec();
            partial.push(b'y');
            worker.write_all(&partial).unwrap();
        });

        let result = Supervisor::new(
            parent,
            RUN,
            ChannelLimits {
                first_stop: &poll_stop,
                ..limits(deadline, &cancel, &storage)
            },
        )
        .receive(|inventory| inventory == b"x", || Ok(TOKEN));
        let Err(ChannelError::Stopped(actual)) = result else {
            panic!("the original proof stop must suppress the incomplete terminal frame");
        };
        assert!(std::ptr::eq(actual, &original));
        assert!(cancel.cause().is_none());
        assert_eq!(storage.live(), 0);
    });
}
