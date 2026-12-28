// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use filament_exact::StorageClass;
use ix_trace_rs::trace;

use super::*;

const RUN: [u8; 32] = [7; 32];
const TOKEN: Authorization = [6; 32];
const BOOTSTRAP: &[u8] = b"caller controls\0path\xff";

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
        bootstrap_bytes: 32,
        custody_bytes: 32,
        admission_bytes: 32,
        terminal_bytes: 32,
    }
}

fn write_bootstrap(parent: &mut UnixStream) {
    let frame = header(RUN, Phase::Bootstrap, UNAUTHORIZED, BOOTSTRAP.len() as u64);
    parent.write_all(&frame).unwrap();
    parent.write_all(BOOTSTRAP).unwrap();
}

fn expect_acknowledged<Inventory>(
    outcome: WorkerAdmission<'_, Inventory>,
) -> AcknowledgedSupervisor<'_, Inventory> {
    match outcome {
        WorkerAdmission::Acknowledged(worker) => worker,
        WorkerAdmission::EarlyRefusal(_) => panic!("expected acknowledged worker"),
    }
}

#[test]
#[trace("FSpec-FR-833-AC-2", "FSpec-FR-833-AC-28")]
fn request_custody_precedes_admission_and_returns_the_original_absolute_deadline() {
    let (parent, child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 128);
    thread::scope(|scope| {
        scope.spawn(|| {
            let cancel = Cancel::new();
            let storage = StorageBudget::new(StorageClass::Workspace, 128);
            let mut worker = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
                .receive_bootstrap()
                .unwrap();
            assert_eq!(
                worker.announce_request(b"original raw bytes").unwrap(),
                4096
            );
            worker
                .admit(b"checked receipt")
                .unwrap()
                .finish(b"outcome")
                .unwrap();
        });
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive_owned(
                BOOTSTRAP,
                |raw| (raw == b"original raw bytes").then_some(4096),
                |raw, receipt| {
                    assert_eq!(raw.bytes(), b"original raw bytes");
                    (receipt.bytes() == b"checked receipt").then_some("accepted")
                },
                || Ok(TOKEN),
            )
            .unwrap();
        let (accepted, terminal) = expect_acknowledged(result).receive_terminal();
        assert_eq!(accepted, "accepted");
        assert_eq!(terminal.unwrap().bytes(), b"outcome");
    });
}

#[test]
#[trace("FSpec-FR-833-AC-2")]
fn admission_cannot_skip_approved_request_custody() {
    let (parent, child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 128);
    thread::scope(|scope| {
        scope.spawn(|| {
            let worker = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
                .receive_bootstrap()
                .unwrap();
            assert!(worker.admit(b"unbound receipt").is_err());
        });
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive_owned(
                BOOTSTRAP,
                |_| panic!("no request bytes are in custody"),
                |_, _| panic!("an admission without custody cannot reach validation"),
                || panic!("an admission without custody must not be authorized"),
            );
        assert!(matches!(
            result,
            Err::<WorkerAdmission<'_, ()>, _>(ChannelError::Frame)
        ));
    });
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
                let worker = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
                    .receive_bootstrap()
                    .unwrap();
                assert_eq!(worker.bootstrap(), BOOTSTRAP);
                assert_eq!(storage.live(), BOOTSTRAP.len() as u64);
                let admitted = worker.admit(b"checked inventory");
                if !accept {
                    assert!(matches!(admitted, Err(ChannelError::Truncated)));
                    return;
                }
                let admitted = admitted.expect("the supervisor acknowledged exactly once");
                assert_eq!(storage.live(), 0);
                launches.fetch_add(1, Ordering::SeqCst);
                admitted.finish(b"opaque FSL outcome").unwrap();
            });

            let accepted = Cell::new(false);
            let outcome = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
                .receive(
                    BOOTSTRAP,
                    |inventory| {
                        assert_eq!(inventory, b"checked inventory");
                        assert_eq!(launches.load(Ordering::SeqCst), 0);
                        accepted.set(accept);
                        accept.then_some("accepted inventory")
                    },
                    || {
                        assert!(accepted.get());
                        Ok(TOKEN)
                    },
                );
            if accept {
                let (inventory, terminal) =
                    expect_acknowledged(outcome.unwrap()).receive_terminal();
                assert_eq!(inventory, "accepted inventory");
                let terminal = terminal.unwrap();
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
fn the_worker_requires_a_bounded_bootstrap_before_admission() {
    for (frame, body, budget, expected) in [
        (
            header(RUN, Phase::Acknowledged, TOKEN, 0),
            &b""[..],
            64,
            "frame",
        ),
        (
            header([8; 32], Phase::Bootstrap, UNAUTHORIZED, 0),
            &b""[..],
            64,
            "frame",
        ),
        (
            header(RUN, Phase::Bootstrap, TOKEN, 0),
            &b""[..],
            64,
            "frame",
        ),
        (
            header(RUN, Phase::Bootstrap, UNAUTHORIZED, 33),
            &b""[..],
            64,
            "large",
        ),
        (
            header(RUN, Phase::Bootstrap, UNAUTHORIZED, 2),
            &b"x"[..],
            64,
            "truncated",
        ),
        (
            header(RUN, Phase::Bootstrap, UNAUTHORIZED, 1),
            &b"x"[..],
            0,
            "storage",
        ),
    ] {
        let (mut parent, child) = UnixStream::pair().unwrap();
        parent.write_all(&frame).unwrap();
        parent.write_all(body).unwrap();
        parent.shutdown(Shutdown::Write).unwrap();
        let cancel = Cancel::new();
        let storage = StorageBudget::new(StorageClass::Workspace, budget);
        let deadline = Instant::now() + Duration::from_secs(5);
        let result =
            Worker::new(child, RUN, limits(deadline, &cancel, &storage)).receive_bootstrap();
        assert!(matches!(
            (result, expected),
            (Err(ChannelError::Frame), "frame")
                | (Err(ChannelError::TooLarge), "large")
                | (Err(ChannelError::Truncated), "truncated")
                | (Err(ChannelError::Storage(_)), "storage")
        ));
        assert_eq!(storage.live(), 0);
    }

    let (parent, mut child) = UnixStream::pair().unwrap();
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
        &[0; 33],
        |_| -> Option<()> { panic!("oversized bootstrap cannot reach admission") },
        || panic!("oversized bootstrap cannot issue authorization"),
    );
    assert!(matches!(result, Err(ChannelError::TooLarge)));
    assert_eq!(child.read(&mut [0]).unwrap(), 0);
}

#[test]
fn early_refusal_keeps_opaque_bytes_and_skips_admission_and_ack() {
    let (parent, child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let refusal = b"opaque refusal\0\xff";
    thread::scope(|scope| {
        scope.spawn(|| {
            let cancel = Cancel::new();
            let storage = StorageBudget::new(StorageClass::Workspace, 64);
            let worker = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
                .receive_bootstrap()
                .unwrap();
            assert_eq!(worker.bootstrap(), BOOTSTRAP);
            worker.refuse(refusal).unwrap();
            assert_eq!(storage.live(), 0);
        });
        let outcome = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(
                BOOTSTRAP,
                |_| -> Option<()> { panic!("an early refusal cannot supply an inventory") },
                || panic!("an early refusal cannot issue authorization"),
            )
            .unwrap();
        let WorkerAdmission::EarlyRefusal(packet) = outcome else {
            panic!("an early refusal cannot become an acknowledged terminal");
        };
        assert_eq!(packet.bytes(), refusal);
        assert_eq!(storage.live(), refusal.len() as u64);
        drop(packet);
        assert_eq!(storage.live(), 0);
    });
}

#[test]
fn early_refusal_requires_unauthorized_bounded_payload_and_eof() {
    for (token, size, body, budget, expected) in [
        (TOKEN, 0, &b""[..], 64, "frame"),
        (UNAUTHORIZED, 1, &b"xy"[..], 64, "frame"),
        (UNAUTHORIZED, 33, &b""[..], 64, "large"),
        (UNAUTHORIZED, 2, &b"x"[..], 64, "truncated"),
        (UNAUTHORIZED, 1, &b"x"[..], 0, "storage"),
    ] {
        let (parent, mut child) = UnixStream::pair().unwrap();
        child
            .write_all(&header(RUN, Phase::EarlyRefusal, token, size))
            .unwrap();
        child.write_all(body).unwrap();
        child.shutdown(Shutdown::Write).unwrap();
        let cancel = Cancel::new();
        let storage = StorageBudget::new(StorageClass::Workspace, budget);
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
            BOOTSTRAP,
            |_| -> Option<()> { panic!("a refusal frame cannot supply an inventory") },
            || panic!("a refusal frame cannot issue authorization"),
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
            BOOTSTRAP,
            |_| -> Option<()> { panic!("a rejected frame cannot reach the admission callback") },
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
            let (bootstrap, _) = channel
                .receive(Phase::Bootstrap, Some(UNAUTHORIZED))
                .unwrap();
            assert_eq!(bootstrap.bytes(), BOOTSTRAP);
            channel
                .send(Phase::Admission, UNAUTHORIZED, b"inventory")
                .unwrap();
            let (_, token) = channel.receive(Phase::Acknowledged, None).unwrap();
            channel.send(Phase::Terminal, token, b"one").unwrap();
            let _ = channel.send(Phase::Terminal, token, b"two");
        });
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(BOOTSTRAP, |_| Some(()), || Ok(TOKEN))
            .unwrap();
        let (_, terminal) = expect_acknowledged(result).receive_terminal();
        assert!(matches!(terminal, Err(ChannelError::Frame)));
        assert_eq!(storage.live(), 0);
    });

    let (mut parent, child) = UnixStream::pair().unwrap();
    write_bootstrap(&mut parent);
    parent
        .write_all(&header(RUN, Phase::Acknowledged, TOKEN, 0))
        .unwrap();
    parent.write_all(&[0]).unwrap();
    parent.shutdown(Shutdown::Write).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
        .receive_bootstrap()
        .unwrap()
        .admit(b"inventory");
    assert!(matches!(result, Err(ChannelError::Frame)));
}

#[test]
fn caller_stop_prevents_admission_or_terminal_publication() {
    let (parent, _child) = UnixStream::pair().unwrap();
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let result = Supervisor::new(parent, RUN, limits(Instant::now(), &cancel, &storage)).receive(
        BOOTSTRAP,
        |_| -> Option<()> { panic!("the original deadline has expired") },
        || Ok(TOKEN),
    );
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, _child) = UnixStream::pair().unwrap();
    let deadline = Instant::now() + Duration::from_millis(30);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
        BOOTSTRAP,
        |_| -> Option<()> { panic!("an idle peer cannot admit") },
        || Ok(TOKEN),
    );
    assert!(matches!(result, Err(ChannelError::Deadline)));

    let (parent, mut child) = UnixStream::pair().unwrap();
    child
        .write_all(&header(RUN, Phase::Admission, UNAUTHORIZED, 1))
        .unwrap();
    child.write_all(b"x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage)).receive(
        BOOTSTRAP,
        |_| {
            cancel.cancel(CancelCause::Requested);
            Some(())
        },
        || panic!("cancellation before acknowledgment prevents token issue"),
    );
    assert!(matches!(
        result,
        Err(ChannelError::Cancelled(CancelCause::Requested))
    ));
    let mut received = Vec::new();
    child.read_to_end(&mut received).unwrap();
    assert_eq!(
        received,
        [
            header(RUN, Phase::Bootstrap, UNAUTHORIZED, BOOTSTRAP.len() as u64).as_slice(),
            BOOTSTRAP
        ]
        .concat()
    );
}

#[test]
fn a_terminal_buffered_before_ack_cannot_supply_its_authorization() {
    for (phase, early_token) in [
        (Phase::Terminal, UNAUTHORIZED),
        (Phase::Terminal, [8; 32]),
        (Phase::EarlyRefusal, UNAUTHORIZED),
    ] {
        let (parent, mut child) = UnixStream::pair().unwrap();
        child
            .write_all(&header(RUN, Phase::Admission, UNAUTHORIZED, 1))
            .unwrap();
        child.write_all(b"x").unwrap();
        child
            .write_all(&header(RUN, phase, early_token, 1))
            .unwrap();
        child.write_all(b"y").unwrap();
        child.shutdown(Shutdown::Write).unwrap();

        let cancel = Cancel::new();
        let storage = StorageBudget::new(StorageClass::Workspace, 64);
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = Supervisor::new(parent, RUN, limits(deadline, &cancel, &storage))
            .receive(
                BOOTSTRAP,
                |inventory| (inventory == b"x").then_some(()),
                || Ok(TOKEN),
            )
            .unwrap();
        let (_, terminal) = expect_acknowledged(result).receive_terminal();
        assert!(matches!(terminal, Err(ChannelError::Frame)));
        assert_eq!(storage.live(), 0);
    }
}

#[test]
fn worker_rejects_acknowledgement_without_a_token() {
    let (mut parent, child) = UnixStream::pair().unwrap();
    write_bootstrap(&mut parent);
    parent
        .write_all(&header(RUN, Phase::Acknowledged, UNAUTHORIZED, 0))
        .unwrap();
    parent.shutdown(Shutdown::Write).unwrap();
    let cancel = Cancel::new();
    let storage = StorageBudget::new(StorageClass::Workspace, 64);
    let deadline = Instant::now() + Duration::from_secs(5);
    let result = Worker::new(child, RUN, limits(deadline, &cancel, &storage))
        .receive_bootstrap()
        .unwrap()
        .admit(b"inventory");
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
            let (bootstrap, _) = worker
                .receive(Phase::Bootstrap, Some(UNAUTHORIZED))
                .unwrap();
            assert_eq!(bootstrap.bytes(), BOOTSTRAP);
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
        .receive(
            BOOTSTRAP,
            |inventory| (inventory == b"x").then_some("accepted"),
            || Ok(TOKEN),
        )
        .unwrap();
        let (inventory, terminal) = expect_acknowledged(result).receive_terminal();
        assert_eq!(inventory, "accepted");
        let Err(ChannelError::Stopped(actual)) = terminal else {
            panic!("the original proof stop must suppress the incomplete terminal frame");
        };
        assert!(std::ptr::eq(actual, &original));
        assert!(cancel.cause().is_none());
        assert_eq!(storage.live(), 0);
    });
}
