// SPDX-License-Identifier: AGPL-3.0-or-later

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use fsl_cst::{ParserContext, SyntaxLimits};
use fsl_foundation::SourceIdentity;
use ix_trace_rs::trace;
use lsp_types::Uri;
use serde_json::{json, Value};
use weavatrix_lsp_wire::{Decoder, JsonRpcCodec};

use super::*;

const ROOT: &str = "file:///fsl/test.fsl";
const DEPENDENCY: &str = "file:///fsl/library.fsl";

fn request(id: i32, method: &str, params: Option<Value>) -> Input {
    let mut packet = json!({ "jsonrpc": "2.0", "id": id, "method": method });
    if let Some(params) = params {
        packet["params"] = params;
    }
    Input::Message(
        JsonRpcCodec::default()
            .decode(&serde_json::to_vec(&packet).unwrap())
            .unwrap(),
    )
}

fn format(id: i32) -> Input {
    request(
        id,
        Formatting::METHOD,
        Some(
            json!({ "textDocument": { "uri": ROOT }, "options": { "tabSize": 4, "insertSpaces": true } }),
        ),
    )
}

fn cancel(id: i32) -> Input {
    notify(CancelNotification::METHOD, json!({ "id": id }))
}

fn notify(method: &str, params: Value) -> Input {
    let packet = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    Input::Message(
        JsonRpcCodec::default()
            .decode(&serde_json::to_vec(&packet).unwrap())
            .unwrap(),
    )
}

fn packets(bytes: &[u8]) -> Vec<Value> {
    let mut packets = Vec::new();
    Decoder::default()
        .push(bytes, |packet| {
            packets.push(serde_json::from_slice(packet).unwrap())
        })
        .unwrap();
    packets
}

fn ready(writer: &mut Vec<u8>) -> Session<&mut Vec<u8>> {
    let mut session = Session::new(writer);
    session.phase = Phase::Ready;
    session
        .documents
        .open(
            ROOT.parse().unwrap(),
            1,
            include_str!("../../tests/fixtures/authoring.fsl").into(),
        )
        .unwrap();
    session
}

#[trace("FR-032-AC-1", "FR-032-AC-7", "FR-032-AC-9")]
#[test]
fn a_computed_cancelled_instance_cannot_settle_a_reused_id() {
    let mut bytes = Vec::new();
    let mut session = ready(&mut bytes);
    session.input(format(10)).unwrap();
    let first = session.take_work().unwrap();
    let computed = Completed {
        work: first,
        answer: Ok(Answer::Format(Vec::new())),
    };
    session.input(format(10)).unwrap();
    session.input(cancel(10)).unwrap();
    session.input(format(10)).unwrap();
    assert!(
        session.take_work().is_none(),
        "the first worker has not returned"
    );
    session.finish(computed).unwrap();
    let next = session
        .take_work()
        .expect("the request using the reused ID runs");
    session
        .finish(Completed {
            work: next,
            answer: Ok(Answer::Format(Vec::new())),
        })
        .unwrap();
    drop(session);

    let replies = packets(&bytes);
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0].get("id"), Some(&Value::Null));
    assert_eq!(replies[0]["error"]["code"], -32600);
    assert_eq!(replies[1]["id"], 10);
    assert_eq!(replies[1]["error"]["code"], -32800);
    assert_eq!(replies[2]["id"], 10);
    assert_eq!(replies[2]["result"], json!([]));
}

#[trace("FR-032-AC-1", "FR-032-AC-7")]
#[test]
fn shutdown_settles_running_and_queued_requests_before_its_reply() {
    let mut bytes = Vec::new();
    let mut session = ready(&mut bytes);
    session.input(format(1)).unwrap();
    session.input(format(2)).unwrap();
    let work = session.take_work().unwrap();
    session.input(request(3, Shutdown::METHOD, None)).unwrap();
    assert_eq!(work.cancel.cause(), Some(CancelCause::Requested));
    assert!(session.admitted.is_empty());
    assert!(session.scheduled.is_empty());
    assert!(session.take_work().is_none());
    session
        .finish(Completed {
            work,
            answer: Ok(Answer::Format(Vec::new())),
        })
        .unwrap();
    drop(session);

    let replies = packets(&bytes);
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["error"]["code"], -32800);
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[1]["error"]["code"], -32800);
    assert_eq!(replies[2]["id"], 3);
    assert_eq!(replies[2].get("result"), Some(&Value::Null));
}

#[trace("FR-032-AC-7")]
#[test]
fn queued_cancel_does_not_start_and_running_cancel_reaches_the_original_owner() {
    let mut bytes = Vec::new();
    let mut session = ready(&mut bytes);
    session.input(format(1)).unwrap();
    session.input(format(2)).unwrap();
    let (polling, first_poll) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let resume = Mutex::new(resume);
    let observed = AtomicBool::new(false);
    let active = RequestId::Integer(1);
    session.admitted.get_mut(&active).unwrap().cancel = Cancel::observing(move || {
        if !observed.swap(true, Ordering::Relaxed) {
            polling.send(()).unwrap();
            resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }
    });
    let work = session.take_work().unwrap();
    let worker = thread::spawn(move || {
        let path = work.snapshot.stamp.path.to_str().unwrap();
        let parsed = fsl_cst::parse_with_cancel(
            &ParserContext::new(),
            SourceIdentity::new("filament", path),
            path,
            work.snapshot.text.as_bytes(),
            SyntaxLimits::default(),
            &work.cancel,
        );
        assert!(parsed.is_err(), "the actual FSL parse must stop");
        assert_eq!(work.cancel.tripped(), Some(CancelCause::Requested));
        work
    });
    first_poll
        .recv_timeout(Duration::from_secs(10))
        .expect("the worker reached the original token");
    session.input(cancel(2)).unwrap();
    session.input(cancel(1)).unwrap();
    assert!(
        session.take_work().is_none(),
        "no queued request can enter the worker"
    );
    release.send(()).unwrap();
    session
        .finish(Completed {
            work: worker.join().unwrap(),
            answer: Ok(Answer::Format(Vec::new())),
        })
        .unwrap();
    assert!(matches!(
        session.take_work().unwrap().operation,
        Operation::Diagnostics
    ));
    drop(session);
    let replies = packets(&bytes);
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["id"], 2);
    assert_eq!(replies[1]["id"], 1);
    assert!(replies.iter().all(|reply| reply["error"]["code"] == -32800));
}

#[trace("FR-032-AC-2", "FR-032-AC-10")]
#[test]
fn opening_a_configured_overlay_cancels_held_work_at_the_same_root_version() {
    let mut bytes = Vec::new();
    let mut session = Session::new(&mut bytes);
    session.phase = Phase::Ready;
    session.documents = Documents::configured(Some(
        json!({(ROOT): {"libraries": {"fixture": DEPENDENCY}}}),
    ))
    .unwrap();
    session
        .documents
        .open(ROOT.parse().unwrap(), 7, "root".into())
        .unwrap();
    let stale = session.take_work().unwrap();
    assert_eq!(stale.snapshot.inputs.len(), 1);
    assert!(stale.snapshot.overlays().is_empty());
    let dependency: Uri = DEPENDENCY.parse().unwrap();
    let updated = session
        .documents
        .open(dependency.clone(), 1, "unsaved library".into())
        .unwrap();
    session.apply(updated).unwrap();
    assert_eq!(stale.cancel.cause(), Some(CancelCause::Requested));
    session
        .finish(Completed {
            work: stale,
            answer: Ok(Answer::Diagnostics(Vec::new())),
        })
        .unwrap();

    let root = session.documents.stamp(ROOT.parse().unwrap()).unwrap();
    assert_eq!(root.version, 7);
    let current = session.documents.snapshot(&root).unwrap();
    assert_eq!(
        current
            .overlays()
            .values()
            .map(Vec::as_slice)
            .collect::<Vec<_>>(),
        vec![b"unsaved library".as_slice()]
    );
    let closed = session.documents.close(dependency).unwrap();
    session.apply(closed).unwrap();
    assert!(!session.documents.is_current(&current));
    let root = session.documents.stamp(ROOT.parse().unwrap()).unwrap();
    assert_eq!(root.version, 7);
    assert!(session
        .documents
        .snapshot(&root)
        .unwrap()
        .overlays()
        .is_empty());
    drop(session);
    let publications = packets(&bytes);
    assert_eq!(publications.len(), 1, "only the close clear may publish");
    assert_eq!(publications[0]["params"]["uri"], DEPENDENCY);
}

#[derive(Clone, Copy)]
enum RootUpdate {
    Change,
    Reopen,
}

impl RootUpdate {
    const TEXT: &str = "new root text";

    fn version(self) -> i32 {
        match self {
            Self::Change => 2,
            Self::Reopen => 1,
        }
    }

    fn apply(self, session: &mut Session<&mut Vec<u8>>) {
        match self {
            Self::Change => session
                .input(notify(
                    DidChangeTextDocument::METHOD,
                    json!({ "textDocument": { "uri": ROOT, "version": self.version() },
                        "contentChanges": [{ "text": Self::TEXT }] }),
                ))
                .unwrap(),
            Self::Reopen => {
                session
                    .input(notify(
                        DidCloseTextDocument::METHOD,
                        json!({ "textDocument": { "uri": ROOT } }),
                    ))
                    .unwrap();
                session.input(notify(DidOpenTextDocument::METHOD,
                    json!({ "textDocument": { "uri": ROOT, "languageId": "fsl", "version": self.version(), "text": Self::TEXT } })
                )).unwrap()
            }
        };
    }

    fn clears(self) -> Vec<Value> {
        match self {
            Self::Change => Vec::new(),
            Self::Reopen => vec![
                json!({ "jsonrpc": "2.0", "method": PublishDiagnostics::METHOD,
                "params": { "uri": ROOT, "version": 1, "diagnostics": [] } }),
            ],
        }
    }
}

fn assert_root_supersession(update: RootUpdate) {
    let mut diagnostics = Vec::new();
    let mut session = ready(&mut diagnostics);
    let held = session.take_work().unwrap();
    assert!(matches!(held.operation, Operation::Diagnostics));
    update.apply(&mut session);
    assert_eq!(held.cancel.cause(), Some(CancelCause::Requested));
    assert!(!session.documents.is_current(&held.snapshot));
    assert!(session.take_work().is_none());
    session
        .finish(Completed {
            work: held,
            answer: Ok(Answer::Diagnostics(vec![Diagnostic {
                message: "obsolete diagnostic".into(),
                ..Default::default()
            }])),
        })
        .unwrap();
    let fresh = session.take_work().unwrap();
    assert_eq!(fresh.snapshot.text.as_ref(), RootUpdate::TEXT);
    assert_eq!(fresh.snapshot.stamp.version, update.version());
    session
        .finish(Completed {
            work: fresh,
            answer: Ok(Answer::Diagnostics(vec![Diagnostic {
                message: "current diagnostic".into(),
                ..Default::default()
            }])),
        })
        .unwrap();
    drop(session);
    let actual = packets(&diagnostics);
    let clears = update.clears();
    assert_eq!(&actual[..clears.len()], clears);
    assert_eq!(actual.len(), clears.len() + 1);
    assert_eq!(actual[clears.len()]["method"], PublishDiagnostics::METHOD);
    assert_eq!(actual[clears.len()]["params"]["uri"], ROOT);
    assert_eq!(actual[clears.len()]["params"]["version"], update.version());
    assert_eq!(
        actual[clears.len()]["params"]["diagnostics"][0]["message"],
        "current diagnostic"
    );

    let mut replies = Vec::new();
    let mut session = ready(&mut replies);
    session.input(format(1)).unwrap();
    let held = session.take_work().unwrap();
    update.apply(&mut session);
    assert_eq!(held.cancel.cause(), Some(CancelCause::Requested));
    session.input(format(1)).unwrap();
    assert!(session.take_work().is_none());
    session
        .finish(Completed {
            work: held,
            answer: Ok(Answer::Format(vec![lsp_types::TextEdit {
                range: Default::default(),
                new_text: "obsolete formatting".into(),
            }])),
        })
        .unwrap();
    let fresh = session.take_work().unwrap();
    assert_eq!(fresh.snapshot.text.as_ref(), RootUpdate::TEXT);
    assert_eq!(fresh.snapshot.stamp.version, update.version());
    session
        .finish(Completed {
            work: fresh,
            answer: Ok(Answer::Format(Vec::new())),
        })
        .unwrap();
    drop(session);
    let actual = packets(&replies);
    assert_eq!(actual.len(), clears.len() + 2);
    assert_eq!(actual[0]["id"], 1);
    assert_eq!(actual[0]["error"]["code"], -32801);
    assert_eq!(&actual[1..1 + clears.len()], clears);
    assert_eq!(actual[clears.len() + 1]["id"], 1);
    assert_eq!(actual[clears.len() + 1]["result"], json!([]));
}

#[trace("FR-032-AC-10")]
#[test]
fn held_root_results_cannot_settle_a_newer_root_version() {
    assert_root_supersession(RootUpdate::Change);
}

#[trace("FR-032-AC-10")]
#[test]
fn held_root_results_cannot_settle_a_reopened_root_at_the_same_version() {
    assert_root_supersession(RootUpdate::Reopen);
}

#[trace("FR-032-AC-3")]
#[test]
fn oversized_diagnostics_clear_the_checked_root_and_log_the_refusal() {
    let mut bytes = Vec::new();
    let mut session = ready(&mut bytes);
    let stamp = session.documents.stamp(ROOT.parse().unwrap()).unwrap();
    session
        .publish(
            &stamp,
            vec![Diagnostic {
                message: "previous diagnostic".into(),
                ..Default::default()
            }],
        )
        .unwrap();
    session
        .publish(
            &stamp,
            vec![Diagnostic {
                message: "x".repeat(7 * wire::MAX_DOCUMENT_BYTES),
                ..Default::default()
            }],
        )
        .unwrap();
    drop(session);

    let actual = packets(&bytes);
    assert_eq!(actual.len(), 3);
    assert_eq!(
        actual[0]["params"]["diagnostics"][0]["message"],
        "previous diagnostic"
    );
    assert_eq!(
        actual[1],
        json!({ "jsonrpc": "2.0", "method": PublishDiagnostics::METHOD,
        "params": { "uri": ROOT, "version": 1, "diagnostics": [] } })
    );
    assert_eq!(actual[2]["method"], LogMessage::METHOD);
    assert_eq!(
        actual[2]["params"]["message"],
        "FSL diagnostics exceed the language server response limit"
    );
}
