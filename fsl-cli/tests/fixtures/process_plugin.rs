// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rust process fixtures for the `fsl-cli` process-provider tests.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

mod execution_wire;

fn main() {
    let Some(kind) = std::env::args().nth(1) else {
        return;
    };
    if kind == "descendant" {
        run_descendant();
    } else if kind == "execution" {
        run_execution_fixture();
    } else if matches!(
        kind.as_str(),
        "echo" | "fr331" | "wrong-result" | "signal" | "temporal-exit"
    ) {
        run_plugin_fixture(&kind);
    }
}

fn run_execution_fixture() {
    use execution_wire::{Case, Event, Outcome, PreparationFailure, Reply, Request, Stop};
    use filament_driver::execution_provider::{
        CommittedGrant, ExecutionReplyItem, ExecutionSettlement, Terminal,
    };

    let mode = std::env::args().nth(2).unwrap_or_default();
    write_frame(&wire_frame(
        0,
        "hello",
        json!({"identity":"execution-fixture"}),
    ));
    let envelope = read_frame();
    let id = envelope["id"].as_u64().expect("request frame id");
    let request: Request =
        serde_json::from_value(envelope["body"].clone()).expect("typed execution request");
    if mode == "exit" {
        std::process::exit(7);
    }
    if mode == "wait-cancel" {
        let marker = std::env::args().nth(3).expect("cancellation marker");
        std::fs::write(marker, b"request received").expect("write cancellation marker");
        let cancel = read_frame();
        assert_eq!(cancel["kind"], "cancel");
        // Deliberately send a result after receiving the host cancellation.
    }
    let mut items: Vec<_> = request
        .items()
        .iter()
        .map(|item| {
            let call = Event {
                family: "evaluation.call".into(),
                occurrence: "p(3)".into(),
                span_ordinal: None,
            };
            // FSpec TC-226 EB-14 (TC-921): the first span is the body-root and.
            let span = Event {
                family: "evaluation.span".into(),
                occurrence: "p.body.and".into(),
                span_ordinal: Some(0),
            };
            let evaluated = |terminal, losses| ExecutionSettlement::Evaluated {
                grants: vec![CommittedGrant {
                    ordinal: 0,
                    record: call.clone(),
                    paid: 1,
                }],
                prefix_length: 1,
                paid: 1,
                terminal,
                losses,
            };
            let settlement = match item.input.case {
                Case::Healthy => evaluated(
                    Terminal::Settled {
                        outcome: Outcome::True,
                    },
                    vec![],
                ),
                Case::Undefined => evaluated(
                    Terminal::Settled {
                        outcome: Outcome::UndefinedDivisionByZero,
                    },
                    vec!["division-loss".into()],
                ),
                Case::Denied => evaluated(
                    Terminal::Stopped {
                        stop: Stop::Denied {
                            event: span,
                            ordinal: 1,
                            limit: item.input.work_limit,
                            consumed: 1,
                            next: 1,
                            attempted_total: 2,
                        },
                    },
                    vec![],
                ),
                Case::Cancelled => evaluated(
                    Terminal::Stopped {
                        stop: Stop::Cancelled {
                            pending: span,
                            ordinal: 1,
                        },
                    },
                    vec![],
                ),
                Case::Unavailable => ExecutionSettlement::PreparationFailed {
                    failure: PreparationFailure::ToolchainUnavailable,
                },
                Case::UnsupportedHardware => ExecutionSettlement::PreparationFailed {
                    failure: PreparationFailure::UnsupportedHardware,
                },
            };
            ExecutionReplyItem {
                request_index: item.request_index,
                entry: item.entry.clone(),
                settlement,
            }
        })
        .collect();
    items.reverse();
    if mode == "missing" {
        items.pop();
    }
    let reply = Reply::new(items);
    let mut body = serde_json::to_value(reply).expect("serialize typed reply");
    match mode.as_str() {
        "unknown" => body["accounting_identity"] = json!("filament.value.accounting/v99"),
        "unknown-format" => body["format"] = json!("filament.execution-provider/v99"),
        "loss" => {
            body["items"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|item| item["request_index"] == 1)
                .unwrap()["settlement"]["losses"] = json!([])
        }
        "prefix" => {
            body["items"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|item| item["request_index"] == 2)
                .unwrap()["settlement"]["paid"] = json!(2)
        }
        _ => {}
    }
    write_frame(&wire_frame(id, "result", body));
    if mode != "wait-cancel" {
        let shutdown = read_frame();
        assert_eq!(shutdown["kind"], "shutdown");
    }
}

fn write_frame(value: &Value) {
    let payload = serde_json::to_vec(value).expect("serialize fixture frame");
    let length = u64::try_from(payload.len()).expect("fixture frame length fits u64");
    let mut output = std::io::stdout().lock();
    output
        .write_all(&length.to_be_bytes())
        .and_then(|()| output.write_all(&payload))
        .and_then(|()| output.flush())
        .expect("write fixture frame");
}

fn read_frame() -> Value {
    let mut input = std::io::stdin().lock();
    let mut prefix = [0; 8];
    input
        .read_exact(&mut prefix)
        .expect("read fixture frame length");
    let length = usize::try_from(u64::from_be_bytes(prefix)).expect("frame length fits usize");
    let mut payload = vec![0; length];
    input.read_exact(&mut payload).expect("read fixture frame");
    serde_json::from_slice(&payload).expect("parse fixture frame")
}

fn wire_frame(id: u64, kind: &str, body: Value) -> Value {
    json!({
        "protocol": "filament.plugin-wire/v1",
        "id": id,
        "kind": kind,
        "body": body,
    })
}

fn run_plugin_fixture(kind: &str) {
    const ECHO: &str = "agent-ix/provider/test";
    const FR331: &str = "agent-ix/provider/fr331-fixture";
    let (identity, hello_body) = match kind {
        "echo" | "wrong-result" => (ECHO, json!({"identity": ECHO, "advertises": []})),
        "fr331" => (
            FR331,
            json!({
                "contract_version": "filament.backend-provider/v1",
                "capability_vocabulary": "filament.capability-kind/v1",
                "manifest": [{
                    "backend": FR331,
                    "advertises": [{"kind": "operation-contract", "mode": "bounded"}],
                    "domains": ["integer"],
                    "bounds": {"max_states": 8}
                }]
            }),
        ),
        "temporal-exit" => (
            "qualification.temporal-exit",
            json!({
                "contract_version": "filament.backend-provider/v1",
                "capability_vocabulary": "filament.capability-kind/v1",
                "manifest": [{
                    "backend": "qualification.temporal-exit",
                    "advertises": [{"kind": "temporal-satisfaction", "mode": "unbounded"}],
                    "dynamics": ["discrete"],
                    "fairness_kinds": [],
                    "tool": {"name": "qualification-temporal-exit", "version": "1"}
                }]
            }),
        ),
        "signal" => (
            "agent-ix/provider/signal-test",
            json!({"identity": "agent-ix/provider/signal-test", "advertises": []}),
        ),
        _ => panic!("unknown Rust plugin fixture kind"),
    };

    if kind == "signal"
        && std::env::var("FILAMENT_PLUGIN_SIGNAL_STAGE")
            .expect("signal stage")
            .starts_with("hello")
    {
        run_signal_hello();
    }
    write_frame(&wire_frame(0, "hello", hello_body));
    loop {
        let request = read_frame();
        match request["kind"].as_str().expect("request kind") {
            "shutdown" => {
                if kind == "signal" {
                    run_signal_shutdown();
                }
                break;
            }
            "cancel" => continue,
            "request" => {
                if kind == "temporal-exit" {
                    let log = std::env::args().nth(2).expect("temporal request log path");
                    std::fs::write(
                        log,
                        serde_json::to_vec(&request["body"]).expect("request bytes"),
                    )
                    .expect("retain the received temporal request");
                    std::process::exit(23);
                }
                if kind == "signal" {
                    run_signal_request();
                }
                if kind == "wrong-result" {
                    write_frame(&wire_frame(
                        request["id"].as_u64().expect("request id"),
                        "result",
                        json!({"identity": "agent-ix/provider/other", "items": []}),
                    ));
                    break;
                }
                let mut body = json!({"identity": identity, "items": []});
                if kind == "echo" || kind == "fr331" {
                    body["items"] = request["body"]["items"].clone();
                }
                write_frame(&wire_frame(
                    request["id"].as_u64().expect("request id"),
                    "result",
                    body,
                ));
            }
            other => panic!("unexpected fixture request kind: {other}"),
        }
    }
    if kind == "echo" {
        eprintln!("opaque provider diagnostic");
    } else if kind == "fr331" {
        eprintln!("FR-331 fixture diagnostic");
    }
}

fn signal_fixture_paths() -> (String, PathBuf, PathBuf, PathBuf, PathBuf) {
    let stage = std::env::var("FILAMENT_PLUGIN_SIGNAL_STAGE").expect("signal stage");
    let ready =
        PathBuf::from(std::env::var_os("FILAMENT_PLUGIN_SIGNAL_READY").expect("ready path"));
    let release =
        PathBuf::from(std::env::var_os("FILAMENT_PLUGIN_SIGNAL_RELEASE").expect("release path"));
    let descendant = PathBuf::from(
        std::env::var_os("FILAMENT_PLUGIN_SIGNAL_DESCENDANT").expect("descendant path"),
    );
    let plugin_marker = PathBuf::from(
        std::env::var_os("FILAMENT_PLUGIN_SIGNAL_PLUGIN_MARKER").expect("plugin marker path"),
    );
    (stage, ready, release, descendant, plugin_marker)
}

fn signal_parent(stage: &str) {
    let signal = if stage.ends_with("-int") {
        "-INT"
    } else {
        "-TERM"
    };
    let parent =
        std::env::var("FILAMENT_PLUGIN_SIGNAL_PARENT_PID").expect("signal test parent pid");
    let status = Command::new("/bin/kill")
        .args([signal, &parent])
        .status()
        .expect("run system signal utility");
    assert!(status.success(), "send lifecycle signal to test process");
}

fn wait_for_release(release: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !release.is_file() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    assert!(release.is_file(), "signal fixture released");
}

#[allow(
    clippy::zombie_processes,
    reason = "The fixture deliberately detaches a descendant so CLI signal tests can verify process-group cancellation."
)]
fn spawn_descendant(marker: &Path) {
    let executable = std::env::current_exe().expect("fixture executable");
    Command::new(executable)
        .arg("descendant")
        .env("FILAMENT_PLUGIN_SIGNAL_DESCENDANT_CHILD", marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn process-group descendant");
}

fn run_signal_hello() {
    let (stage, ready, release, _, plugin_marker) = signal_fixture_paths();
    std::fs::write(ready, b"ready").expect("write hello readiness");
    wait_for_release(&release);
    signal_parent(&stage);
    thread::sleep(Duration::from_secs(2));
    std::fs::write(plugin_marker, b"leaked").expect("write late plugin marker");
}

fn run_signal_request() {
    let (stage, ready, release, descendant, plugin_marker) = signal_fixture_paths();
    spawn_descendant(&descendant);
    std::fs::write(ready, b"ready").expect("write request readiness");
    wait_for_release(&release);
    signal_parent(&stage);
    let cancel = read_frame();
    assert_eq!(cancel["kind"], "cancel");
    thread::sleep(Duration::from_secs(2));
    std::fs::write(plugin_marker, b"leaked").expect("write late plugin marker");
}

fn run_signal_shutdown() {
    let (stage, ready, release, descendant, plugin_marker) = signal_fixture_paths();
    spawn_descendant(&descendant);
    std::fs::write(ready, b"ready").expect("write shutdown readiness");
    wait_for_release(&release);
    signal_parent(&stage);
    thread::sleep(Duration::from_secs(2));
    std::fs::write(plugin_marker, b"leaked").expect("write late plugin marker");
}

fn run_descendant() {
    let marker = std::env::var_os("FILAMENT_PLUGIN_SIGNAL_DESCENDANT_CHILD")
        .expect("descendant marker path");
    thread::sleep(Duration::from_millis(600));
    std::fs::write(marker, b"leaked").expect("write descendant marker");
}
