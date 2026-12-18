// SPDX-License-Identifier: AGPL-3.0-or-later
//! Fixture evidence for the execution exchange and its real PL-3 reader.

#[path = "../../tests/fixtures/execution_wire.rs"]
mod wire;

use std::convert::Infallible;
use std::ffi::OsString;
use std::time::{Duration, Instant};

use filament_driver::execution_provider::{
    admit_execution_reply, AdmissionError, ExecutionItem, ExecutionSettlement, ItemAdmission,
    Terminal,
};
use filament_exact::{Cancel, CancelCause};
use filament_plugin_host::{FrameLimits, PluginError, PluginSession, RunLimits, SessionStart};
use ix_trace_rs::trace;
use serde_json::{json, Value};

use wire::{Case, Input, Outcome, PreparationFailure, Reply, Request, Settlement, Stop};

fn request() -> Request {
    Request::new(
        [
            Case::Healthy,
            Case::Undefined,
            Case::Denied,
            Case::Cancelled,
            Case::Unavailable,
            Case::UnsupportedHardware,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, case)| ExecutionItem {
            request_index: u64::try_from(index).unwrap(),
            entry: format!("entry-{index}"),
            input: Input {
                case,
                work_limit: 1,
            },
            initial_paid: 0,
        })
        .collect(),
    )
    .unwrap()
}

// Independent fixture oracle at the owner's validation boundary. Real FSL
// will validate the complete owner records using its admitted entry/evaluator.
fn check_owner(
    item: &ExecutionItem<String, Input, u64>,
    settlement: &Settlement,
) -> Result<(), &'static str> {
    let unavailable = match item.input.case {
        Case::Unavailable => Some(PreparationFailure::ToolchainUnavailable),
        Case::UnsupportedHardware => Some(PreparationFailure::UnsupportedHardware),
        _ => None,
    };
    if let Some(failure) = unavailable {
        return if *settlement == (ExecutionSettlement::PreparationFailed { failure }) {
            Ok(())
        } else {
            Err("expected preparation failure")
        };
    }
    let ExecutionSettlement::Evaluated {
        grants,
        prefix_length,
        paid,
        terminal,
        losses,
    } = settlement
    else {
        return Err("expected evaluation data");
    };
    let [grant] = grants.as_slice() else {
        return Err("expected one call grant");
    };
    if grant.ordinal != 0
        || grant.paid != 1
        || grant.record.family != "evaluation.call"
        || grant.record.occurrence != "p(3)"
        || grant.record.span_ordinal.is_some()
        || *prefix_length != 1
        || *paid != 1
    {
        return Err("wrong paid call grant");
    }
    let matches = match (item.input.case, terminal) {
        (
            Case::Healthy,
            Terminal::Settled {
                outcome: Outcome::True,
            },
        ) => losses.is_empty(),
        (
            Case::Undefined,
            Terminal::Settled {
                outcome: Outcome::UndefinedDivisionByZero,
            },
        ) => losses == &["division-loss"],
        (
            Case::Denied,
            Terminal::Stopped {
                stop:
                    Stop::Denied {
                        event,
                        ordinal,
                        limit,
                        consumed,
                        next,
                        attempted_total,
                    },
            },
        ) => {
            event.family == "evaluation.span"
                && event.occurrence == "p.body.and"
                && event.span_ordinal == Some(0)
                && *ordinal == 1
                && *limit == item.input.work_limit
                && *consumed == 1
                && *next == 1
                && *attempted_total == 2
                && losses.is_empty()
        }
        (
            Case::Cancelled,
            Terminal::Stopped {
                stop: Stop::Cancelled { pending, ordinal },
            },
        ) => {
            pending.family == "evaluation.span"
                && pending.occurrence == "p.body.and"
                && pending.span_ordinal == Some(0)
                && *ordinal == 1
                && losses.is_empty()
        }
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err("result, stop or losses differ from owner evidence")
    }
}

type Session = PluginSession<Value, Value, Infallible>;

fn start(mode: &str, other: Option<OsString>) -> Session {
    let mut arguments = vec![OsString::from("execution"), OsString::from(mode)];
    arguments.extend(other);
    PluginSession::start(
        SessionStart {
            executable: &super::fixture_executable(),
            arguments: &arguments,
            limits: RunLimits {
                frames: FrameLimits {
                    max_frame_bytes: 64 * 1024,
                    max_total_bytes: 256 * 1024,
                },
                max_stderr_bytes: 4096,
                max_memory_bytes: 256 * 1024 * 1024,
                memory_limit_requested: false,
                max_cpu_ms: 10_000,
                cancellation_grace: Duration::from_millis(500),
            },
            cancel: &Cancel::new(),
        },
        |_| Ok(()),
    )
    .expect("fixture hello admitted")
}

type ExchangeError = PluginError<Infallible, AdmissionError<&'static str>, Value>;

fn exchange(
    session: &mut Session,
    request: &Request,
    cancel: &Cancel,
) -> Result<Reply, ExchangeError> {
    session.request_with_timeout(request, cancel, Duration::from_secs(5), |_, reply| {
        admit_execution_reply(request, reply, cancel, check_owner).map(|_| ())
    })
}

#[trace("FR-008-AC-3", "FR-008-AC-4", "FR-008-AC-5")]
#[test]
fn execution_provider_real_reader_preserves_exact_typed_items() {
    let request = request();
    let cancel = Cancel::new();
    let mut session = start("ordinary", None);
    let reply = exchange(&mut session, &request, &cancel).unwrap();
    session.shutdown().unwrap();
    let mut checked = Vec::new();
    let native = admit_execution_reply(&request, &reply, &cancel, |item, settlement| {
        checked.push(item.request_index);
        check_owner(item, settlement)
    })
    .unwrap();
    assert_eq!(checked, [0, 1, 2, 3, 4, 5]);
    assert_eq!(native.len(), 6);
    for (requested, admitted) in request.items().iter().zip(native.iter()) {
        let ItemAdmission::Answered(answer) = admitted else {
            panic!("fixture omitted an item");
        };
        assert_eq!(answer.request_index, requested.request_index);
        assert_eq!(answer.entry, requested.entry);
        check_owner(requested, &answer.settlement).unwrap();
    }

    let mut session = start("missing", None);
    let reply = exchange(&mut session, &request, &cancel).unwrap();
    session.shutdown().unwrap();
    let partial = admit_execution_reply(&request, &reply, &cancel, check_owner).unwrap();
    assert_eq!(
        partial[0],
        ItemAdmission::MissingTerminalRecord { request_index: 0 }
    );
    assert_eq!(&partial[1..], &native[1..]);
    let during_admission = Cancel::new();
    let result = admit_execution_reply(&request, &reply, &during_admission, |_, _| {
        during_admission.cancel(CancelCause::Requested);
        Err("owner rejection concurrent with caller cancellation")
    });
    assert_eq!(
        result,
        Err(AdmissionError::Cancelled(CancelCause::Requested))
    );
}

#[trace("FR-008-AC-3", "FR-008-AC-4")]
#[test]
fn execution_provider_rejects_record_and_identity_corruption() {
    let request = request();
    let cancel = Cancel::new();
    let mut session = start("ordinary", None);
    let reply = exchange(&mut session, &request, &cancel).unwrap();
    session.shutdown().unwrap();
    let body = serde_json::to_value(reply).unwrap();
    let mut malformed = body.clone();
    let duplicate = malformed["items"][0].clone();
    malformed["items"].as_array_mut().unwrap().push(duplicate);
    let duplicate: Reply = serde_json::from_value(malformed).unwrap();
    assert!(matches!(
        admit_execution_reply(&request, &duplicate, &cancel, check_owner),
        Err(AdmissionError::Index(_))
    ));
    for (member, value) in [
        ("request_index", json!(42)),
        ("entry", json!("foreign-entry")),
    ] {
        let mut malformed = body.clone();
        malformed["items"][0][member] = value;
        let wrong: Reply = serde_json::from_value(malformed).unwrap();
        assert!(matches!(
            admit_execution_reply(&request, &wrong, &cancel, check_owner),
            Err(AdmissionError::Unexpected(_) | AdmissionError::WrongEntry(_))
        ));
    }
    let mut malformed = body;
    // The last item on the wire is the first requested item.
    malformed["items"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["settlement"]["grants"][0]["ordinal"] = json!(1);
    let wrong: Reply = serde_json::from_value(malformed).unwrap();
    assert_eq!(
        admit_execution_reply(&request, &wrong, &cancel, check_owner),
        Err(AdmissionError::PaidPrefix(0))
    );

    for mode in ["unknown", "unknown-format", "loss", "prefix"] {
        let mut session = start(mode, None);
        let error = exchange(&mut session, &request, &cancel)
            .expect_err("malformed child response cannot settle");
        match mode {
            "unknown" | "unknown-format" => assert!(
                matches!(
                    error.primary_cause(),
                    PluginError::Frame(_) | PluginError::Json(_)
                ),
                "{error:?}"
            ),
            "loss" => assert!(
                matches!(
                    error.primary_cause(),
                    PluginError::ResultValidation(AdmissionError::Owner { index: 1, .. })
                ),
                "{error:?}"
            ),
            "prefix" => assert!(
                matches!(
                    error.primary_cause(),
                    PluginError::ResultValidation(AdmissionError::PaidPrefix(2))
                ),
                "{error:?}"
            ),
            _ => unreachable!(),
        }
    }
}

#[trace("FR-008-AC-5")]
#[test]
fn execution_provider_child_death_and_caller_cancellation_publish_no_value() {
    let request = request();
    let cancel = Cancel::new();
    let error = exchange(&mut start("exit", None), &request, &cancel).unwrap_err();
    assert!(
        matches!(
            error.primary_cause(),
            PluginError::Exited(_) | PluginError::MissingFrame
        ),
        "{error:?}"
    );

    let marker_dir = tempfile::tempdir().unwrap();
    let marker = marker_dir.path().join("received");
    let mut session = start("wait-cancel", Some(marker.as_os_str().to_owned()));
    let trigger = cancel.clone();
    let sender = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(4);
        while !marker.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            marker.exists(),
            "child received request before cancellation"
        );
        trigger.cancel(CancelCause::Requested);
    });
    let error = exchange(&mut session, &request, &cancel).unwrap_err();
    sender.join().unwrap();
    assert!(
        matches!(
            error.primary_cause(),
            PluginError::Cancelled
                | PluginError::ResultValidation(AdmissionError::Cancelled(CancelCause::Requested))
        ),
        "{error:?}"
    );
    let again = exchange(&mut session, &request, &Cancel::new()).unwrap_err();
    assert!(matches!(again.primary_cause(), PluginError::SessionClosed));
}
