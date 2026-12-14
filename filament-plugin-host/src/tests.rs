// SPDX-License-Identifier: AGPL-3.0-or-later

use super::{
    spawn_writer, write_frame_control, Envelope, FrameError, FrameLimits, FrameReader, FrameWriter,
    Kind, PluginError, PluginSession, RunLimits, SessionStart, PROTOCOL,
};
use filament_exact::Cancel;
use filament_exact::CancelCause;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize, PartialEq)]
struct TestManifest {
    identity: String,
    advertises: Vec<String>,
}

#[derive(Serialize)]
struct TestRequest {
    items: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct TestResult {
    identity: String,
    items: Vec<String>,
}

const LIMITS: FrameLimits = FrameLimits {
    max_frame_bytes: 1024,
    max_total_bytes: 4096,
};

#[test]
fn frame_round_trips_one_canonical_value() {
    let envelope = Envelope {
        protocol: PROTOCOL.to_owned(),
        id: 7,
        kind: Kind::Request,
        body: serde_json::json!({"z": 1, "a": true}),
    };
    let mut bytes = Vec::new();
    FrameWriter::new(&mut bytes, LIMITS)
        .write(&envelope)
        .expect("canonical frame writes");
    assert_eq!(
        u64::from_be_bytes(bytes[..8].try_into().expect("length")),
        (bytes.len() - 8) as u64
    );
    let mut reader = FrameReader::new(bytes.as_slice(), LIMITS);
    assert_eq!(
        reader.read::<Envelope>().expect("frame reads"),
        Some(envelope)
    );
    assert_eq!(reader.read::<Envelope>().expect("clean EOF"), None);
}

/// Trace: FR-013-AC-7, TC-024; refuse non-canonical and oversized input before decoding.
#[test]
fn reader_rejects_noncanonical_and_oversized_frames() {
    let mut noncanonical = (13_u64).to_be_bytes().to_vec();
    noncanonical.extend_from_slice(b"{\"b\":1,\"a\":2}");
    assert!(matches!(
        FrameReader::new(noncanonical.as_slice(), LIMITS).read::<serde_json::Value>(),
        Err(FrameError::NonCanonical)
    ));

    let oversized = (1025_u64).to_be_bytes();
    assert!(matches!(
        FrameReader::new(oversized.as_slice(), LIMITS).read::<serde_json::Value>(),
        Err(FrameError::FrameTooLarge { .. })
    ));
}

/// Trace: FR-013-AC-7, TC-024; input and output share one aggregate frame budget.
#[test]
fn writer_and_reader_enforce_aggregate_bytes() {
    let value = serde_json::json!("x");
    let small = FrameLimits {
        max_frame_bytes: 32,
        max_total_bytes: 10,
    };
    let mut bytes = Vec::new();
    let mut writer = FrameWriter::new(&mut bytes, small);
    assert!(matches!(
        writer.write(&value),
        Err(FrameError::RunTooLarge { .. })
    ));
    let mut framed = Vec::new();
    FrameWriter::new(&mut framed, LIMITS)
        .write(&value)
        .expect("first frame writes");
    let mut reader = FrameReader::new(framed.as_slice(), small);
    assert!(matches!(
        reader.read::<serde_json::Value>(),
        Err(FrameError::RunTooLarge { .. })
    ));
}

/// Trace: FR-013-AC-2, TC-023; reject protocol identity before decoding a typed body.
#[test]
fn body_decode_requires_protocol_identity() {
    let envelope = Envelope {
        protocol: "other/v1".to_owned(),
        id: 1,
        kind: Kind::Hello,
        body: serde_json::json!({"identity": "p"}),
    };
    assert!(matches!(
        envelope.decode_body::<serde_json::Value>(),
        Err(FrameError::WrongProtocol(_))
    ));
}

fn failure_fixture() -> std::path::PathBuf {
    ensure_fixture_runtime("python3").unwrap_or_else(|message| panic!("{message}"));
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/failure-plugin.py")
}

fn echo_fixture() -> std::path::PathBuf {
    ensure_fixture_runtime("python3").unwrap_or_else(|message| panic!("{message}"));
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/echo-plugin.py")
}

fn ensure_fixture_runtime(executable: &str) -> Result<(), String> {
    let available = Command::new(executable)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if available {
        Ok(())
    } else {
        Err(format!(
            "filament-plugin-host tests require fixture runtime {executable:?}; install Python 3 and rerun make test"
        ))
    }
}

fn ready_fixture_path() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "filament-plugin-host-ready-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time is after epoch")
            .as_nanos()
    ))
}

struct StopEscapedFixture {
    release: std::path::PathBuf,
    stop: std::path::PathBuf,
    armed: bool,
}

impl StopEscapedFixture {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StopEscapedFixture {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = std::fs::write(&self.release, b"release");
        let _ = std::fs::write(&self.stop, b"stop");
    }
}

fn cancel_after_fixture_ready(
    path: std::path::PathBuf,
    cancel: Cancel,
) -> thread::JoinHandle<Instant> {
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !path.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            path.exists(),
            "fixture reaches the synchronized cancellation point"
        );
        let cancelled_at = Instant::now();
        cancel.cancel(CancelCause::Requested);
        cancelled_at
    })
}

fn session_limits() -> RunLimits {
    RunLimits {
        frames: LIMITS,
        max_stderr_bytes: 128,
        max_memory_bytes: 4_294_967_296,
        memory_limit_requested: false,
        max_cpu_ms: 600_000,
        cancellation_grace: Duration::from_millis(250),
    }
}

fn test_request() -> TestRequest {
    TestRequest {
        items: vec!["item-1".to_owned()],
    }
}

#[cfg(unix)]
/// Trace: FR-013-AC-1, FR-013-AC-2, FR-013-AC-3, TC-023; admit hello and serve zero or multiple requests.
#[test]
fn session_admits_hello_then_accepts_zero_or_multiple_requests() {
    let cancel = Cancel::new();
    let executable = echo_fixture();
    for request_count in 0..=2 {
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &[],
                limits: session_limits(),
                cancel: &cancel,
            },
            |manifest| {
                (manifest.identity == "agent-ix/provider/test")
                    .then_some(())
                    .ok_or_else(|| "unexpected identity".to_owned())
            },
        )
        .expect("hello is admitted before any request exists");
        assert_eq!(
            session
                .manifest()
                .map(|manifest| manifest.identity.as_str()),
            Some("agent-ix/provider/test")
        );
        for index in 0..request_count {
            let item = format!("item-{}", index + 1);
            let request = TestRequest {
                items: vec![item.clone()],
            };
            let result = session
                .request(&request, &cancel, |manifest, result: &TestResult| {
                    (manifest.identity == result.identity && result.items == request.items)
                        .then_some(())
                        .ok_or_else(|| "result did not match request".to_owned())
                })
                .expect("session returns each validated result");
            assert_eq!(result.items, [item]);
        }
        let finished = session
            .shutdown()
            .expect("session shuts down after zero, one, or two requests");
        assert_eq!(finished.manifest.identity, "agent-ix/provider/test");
        assert_eq!(finished.stderr, b"opaque provider diagnostic\n");
    }
}

#[cfg(unix)]
/// Trace: FR-013-AC-5, TC-025; return a validated settlement received within cancellation grace.
#[test]
fn session_preserves_valid_result_received_during_cancel_grace() {
    let cancel = Cancel::new();
    let notifier = cancel.clone();
    let ready = ready_fixture_path();
    let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
    let executable = echo_fixture();
    let arguments = [OsString::from("wait-cancel"), ready.as_os_str().to_owned()];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let request = test_request();
    let result = session
        .request(&request, &cancel, |manifest, result: &TestResult| {
            (manifest.identity == result.identity && result.items == request.items)
                .then_some(())
                .ok_or_else(|| "invalid settlement".to_owned())
        })
        .expect("valid cancellation-grace settlement is retained");
    assert_eq!(result.items, request.items);
    cancellation.join().expect("cancellation sender exits");
    session.shutdown().expect("settled session shuts down");
    let _ = std::fs::remove_file(ready);
}

/// Trace: FR-013-AC-5, TC-025; a completed writer notification wins the simultaneous cancel.
#[test]
fn completed_write_notification_wins_cancellation() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let (sender, receiver) = super::mpsc::channel();
    sender.send(Ok(())).expect("writer completion is queued");
    let result = super::completed_write_wins_cancellation::<String, String, serde_json::Value>(
        &receiver, &cancel,
    );
    assert!(matches!(result, Some(Ok(()))));
}

#[cfg(unix)]
/// Trace: FR-013-AC-2, FR-013-AC-4, TC-023, TC-024; preserve admission, validation, plugin fault, and exit failures.
#[test]
fn session_reports_admission_result_fault_and_exit_failures_with_diagnostics() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("echo")];
    let rejected = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Err::<(), _>("rejected hello".to_owned()),
    ) {
        Ok(_) => panic!("admission rejection stops before a request"),
        Err(error) => error,
    };
    assert!(matches!(
        rejected.primary_cause(),
        PluginError::ManifestAdmission(_)
    ));

    for (mode, expected) in [
        ("invalid-result", "validation"),
        ("fault", "fault"),
        ("nonzero", "exit"),
    ] {
        let arguments = [OsString::from(mode)];
        let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
            SessionStart {
                executable: &executable,
                arguments: &arguments,
                limits: session_limits(),
                cancel: &cancel,
            },
            |_manifest| Ok::<(), String>(()),
        )
        .expect("hello is admitted");
        let request = test_request();
        let result = session.request(&request, &cancel, |_, result: &TestResult| {
            (result.identity == "agent-ix/provider/test")
                .then_some(())
                .ok_or_else(|| "unexpected identity".to_owned())
        });
        let error = result.expect_err("fixture failure is preserved");
        match expected {
            "validation" => assert!(matches!(
                error.primary_cause(),
                PluginError::ResultValidation(_)
            )),
            "fault" => assert!(matches!(error.primary_cause(), PluginError::Fault(_))),
            "exit" => assert!(
                matches!(error.primary_cause(), PluginError::Exited(status) if status.code() == Some(17))
            ),
            _ => unreachable!(),
        }
        let PluginError::WithDiagnostics { stderr, .. } = &error else {
            panic!("failures retain process diagnostics");
        };
        if expected == "exit" {
            assert!(stderr
                .windows(b"plugin exited with failure".len())
                .any(|window| window == b"plugin exited with failure"));
        }
    }
}

/// Trace: FR-013-AC-4, FR-013-AC-5, TC-024, TC-025; a plugin fault during cancellation grace remains a fault.
#[cfg(unix)]
#[test]
fn cancellation_grace_preserves_plugin_faults() {
    let cancel = Cancel::new();
    let notifier = cancel.clone();
    let ready = ready_fixture_path();
    let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
    let executable = failure_fixture();
    let arguments = [
        OsString::from("fault-after-cancel"),
        ready.as_os_str().to_owned(),
    ];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let request = test_request();
    let error = session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect_err("fault during cancellation grace is not remapped");
    assert!(matches!(error.primary_cause(), PluginError::Fault(_)));
    cancellation.join().expect("cancellation sender exits");
    let _ = std::fs::remove_file(ready);
}

/// Trace: FR-013-AC-5, FR-013-AC-9, TC-025; grace expiry kills the process group and joins workers within one second.
#[cfg(unix)]
#[test]
fn cancellation_grace_expiry_terminates_the_plugin() {
    let cancel = Cancel::new();
    let notifier = cancel.clone();
    let ready = ready_fixture_path();
    let executable = failure_fixture();
    let arguments = [
        OsString::from("ignore-cancel"),
        ready.as_os_str().to_owned(),
    ];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    assert_eq!(
        session.manifest().expect("admitted manifest").identity,
        "agent-ix/provider/test"
    );
    let cancellation = cancel_after_fixture_ready(ready.clone(), notifier);
    let grace = session.limits.cancellation_grace;
    let request = test_request();
    let error = session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect_err("missing settlement expires cancellation grace");
    let finished_at = Instant::now();
    let cancelled_at = cancellation.join().expect("cancellation sender exits");
    assert!(matches!(error.primary_cause(), PluginError::Cancelled));
    let elapsed = finished_at.duration_since(cancelled_at);
    assert!(elapsed >= grace, "cancellation must wait for grace expiry");
    assert!(
        elapsed < grace + Duration::from_secs(1),
        "cleanup finishes within one second after grace expiry"
    );
    assert!(matches!(
        &error,
        PluginError::WithDiagnostics {
            process_tree_cleanup_failed: false,
            reader_join_failed: false,
            writer_join_failed: false,
            ..
        }
    ));
    let _ = std::fs::remove_file(ready);
}

/// Trace: FR-013-AC-9, FR-013-AC-10, TC-026; kill descendants holding inherited pipes.
#[cfg(unix)]
#[test]
fn shutdown_kills_descendant_holding_stdout_and_bounds_reader_join() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("descendant-hang")];
    let mut limits = session_limits();
    limits.cancellation_grace = Duration::from_millis(100);
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits,
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let request = test_request();
    session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect("plugin settles the request");
    let started = Instant::now();
    let error = session
        .shutdown()
        .expect_err("inherited stdout remains open");
    assert!(matches!(
        error.primary_cause(),
        PluginError::ShutdownTimeout
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    match error {
        PluginError::WithDiagnostics {
            reader_join_failed,
            writer_join_failed,
            ..
        } => {
            assert!(
                !reader_join_failed,
                "group cleanup releases inherited stdout"
            );
            assert!(!writer_join_failed, "shutdown releases the stdin writer");
        }
        other => panic!("expected cleanup diagnostics, got {other:?}"),
    }
}

#[cfg(unix)]
/// Trace: FR-013-AC-7, FR-013-AC-9, FR-013-AC-10, TC-024, TC-026; preserve truncated frames and bound stderr.
#[test]
fn session_preserves_truncated_hello_status_and_bounds_stderr() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let eof_arguments = [OsString::from("eof-before-hello")];
    let eof_error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &eof_arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    ) {
        Ok(_) => panic!("EOF before hello preserves the child's exit status"),
        Err(error) => error,
    };
    assert!(matches!(
        eof_error.primary_cause(),
        PluginError::Exited(status) if status.code() == Some(17)
    ));

    let arguments = [OsString::from("truncated-hello")];
    let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    ) {
        Ok(_) => panic!("truncated hello fails"),
        Err(error) => error,
    };
    assert!(matches!(
        error.primary_cause(),
        PluginError::Exited(status) if status.code() == Some(17)
    ));

    let arguments = [OsString::from("stderr")];
    let mut limits = session_limits();
    limits.max_stderr_bytes = 17;
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits,
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let request = test_request();
    session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect("request succeeds");
    let finished = session.shutdown().expect("shutdown succeeds");
    assert_eq!(finished.stderr, vec![b'x'; 17]);
    assert!(finished.stderr_truncated);
}

/// Trace: FR-013-AC-13, TC-027; report an actionable fixture runtime prerequisite.
#[test]
fn fixture_runtime_prerequisite_names_python3() {
    assert_eq!(ensure_fixture_runtime("python3"), Ok(()));
    assert_eq!(
            ensure_fixture_runtime("filament-plugin-host-python3-missing-test"),
            Err("filament-plugin-host tests require fixture runtime \"filament-plugin-host-python3-missing-test\"; install Python 3 and rerun make test".to_owned())
        );
}

#[cfg(unix)]
/// Trace: FR-013-AC-6, TC-025; deadlines interrupt a blocked request write.
#[test]
fn blocked_request_write_observes_deadline_within_a_bounded_interval() {
    let cancel = Cancel::new();
    let notifier = cancel.clone();
    let ready = ready_fixture_path();
    let ready_for_thread = ready.clone();
    let cancellation = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready_for_thread.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            ready_for_thread.exists(),
            "blocked fixture is synchronized before timeout"
        );
        notifier.cancel(CancelCause::Deadline);
    });
    let executable = failure_fixture();
    let arguments = [
        OsString::from("blocked-write"),
        ready.as_os_str().to_owned(),
    ];
    let mut limits = session_limits();
    limits.frames.max_frame_bytes = 2 * 1024 * 1024;
    limits.frames.max_total_bytes = 4 * 1024 * 1024;
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits,
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let request = TestRequest {
        items: vec!["x".repeat(1024 * 1024)],
    };
    let started = Instant::now();
    let error = session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect_err("deadline interrupts a blocked request write");
    assert!(matches!(error.primary_cause(), PluginError::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(2));
    cancellation.join().expect("deadline sender exits");
    let _ = std::fs::remove_file(ready);
}

/// Trace: FR-013-AC-1, TC-023; refuse bare executable names.
#[cfg(unix)]
#[test]
fn session_refuses_bare_executable_names() {
    let cancel = Cancel::new();
    let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: Path::new("bare-plugin-name"),
            arguments: &[],
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    ) {
        Ok(_) => panic!("bare executable names are not resolved through PATH"),
        Err(error) => error,
    };
    assert!(matches!(error, PluginError::BareExecutableName(_)));
}

/// Trace: FR-013-AC-2, TC-023; reject protocol identity before manifest admission.
#[cfg(unix)]
#[test]
fn session_rejects_wrong_protocol_before_admission() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("wrong-protocol")];
    let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    ) {
        Ok(_) => panic!("wrong protocol must not reach admission"),
        Err(error) => error,
    };
    assert!(matches!(
        error.primary_cause(),
        PluginError::Frame(FrameError::WrongProtocol(_))
    ));
}

/// Trace: FR-013-AC-4, FR-013-AC-7, TC-024; reject a response correlated to another request.
#[cfg(unix)]
#[test]
fn session_rejects_wrong_request_id() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("wrong-id")];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let error = session
        .request(
            &test_request(),
            &cancel,
            |_manifest, _result: &TestResult| Ok::<(), String>(()),
        )
        .expect_err("wrong request id is rejected");
    assert!(matches!(
        error.primary_cause(),
        PluginError::UnexpectedId {
            expected: 1,
            actual: 2
        }
    ));
}

/// Trace: TC-026; verify the escaped fixture's request marker names its own path.
#[cfg(target_os = "macos")]
#[test]
fn escaped_fixture_request_marker_is_distinct_from_cleanup_marker() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let ready = ready_fixture_path();
    let writing = PathBuf::from(format!("{}.writing", ready.display()));
    let release = PathBuf::from(format!("{}.release", ready.display()));
    let stop = PathBuf::from(format!("{}.stop", ready.display()));
    let mut stop_escaped_fixture = StopEscapedFixture {
        release: release.clone(),
        stop: stop.clone(),
        armed: true,
    };
    let done = PathBuf::from(format!("{}.done", ready.display()));
    let request_marker = PathBuf::from(format!("{}.request", ready.display()));
    let arguments = [
        OsString::from("escaped-descendant-memory"),
        ready.as_os_str().to_owned(),
        writing.as_os_str().to_owned(),
        release.as_os_str().to_owned(),
        stop.as_os_str().to_owned(),
        done.as_os_str().to_owned(),
        request_marker.as_os_str().to_owned(),
    ];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !writing.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        writing.exists(),
        "escaped descendant exposed its partial write"
    );
    assert!(!ready.exists(), "ready is hidden before release");
    std::fs::write(&release, b"release").expect("release complete JSON publication");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ready.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(ready.exists(), "complete JSON is published");

    session
        .request(
            &test_request(),
            &cancel,
            |_manifest, _result: &TestResult| Ok::<(), String>(()),
        )
        .expect("fixture accepts the request");
    assert!(
        request_marker.exists(),
        "the request marker uses its declared argv path"
    );
    assert!(
        !done.exists(),
        "request handling does not forge the cleanup-complete marker"
    );

    std::fs::write(&stop, b"stop").expect("release escaped descendant fixture");
    let deadline = Instant::now() + Duration::from_secs(1);
    while !done.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        done.exists(),
        "escaped descendant exits after cleanup signal"
    );
    stop_escaped_fixture.disarm();
    let _ = std::fs::remove_file(ready);
    let _ = std::fs::remove_file(writing);
    let _ = std::fs::remove_file(release);
    let _ = std::fs::remove_file(stop);
    let _ = std::fs::remove_file(done);
    let _ = std::fs::remove_file(request_marker);
}

#[test]
fn escaped_fixture_guard_disarm_preserves_cleanup_without_recreating_markers() {
    let base = ready_fixture_path();
    let release = PathBuf::from(format!("{}.release", base.display()));
    let stop = PathBuf::from(format!("{}.stop", base.display()));
    let mut guard = StopEscapedFixture {
        release: release.clone(),
        stop: stop.clone(),
        armed: true,
    };
    guard.disarm();
    drop(guard);
    assert!(!release.exists());
    assert!(!stop.exists());

    let guard = StopEscapedFixture {
        release: release.clone(),
        stop: stop.clone(),
        armed: true,
    };
    drop(guard);
    assert!(release.exists(), "armed cleanup releases publication wait");
    assert!(stop.exists(), "armed cleanup stops escaped fixture");
    let _ = std::fs::remove_file(release);
    let _ = std::fs::remove_file(stop);
}

struct SlowWriter;

impl std::io::Write for SlowWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        thread::sleep(Duration::from_millis(500));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Trace: FR-013-AC-5, FR-013-AC-9, TC-025; control writes use the configured grace.
#[test]
fn cancellation_control_write_wait_is_bounded_by_grace() {
    let (writer, worker) = spawn_writer(
        SlowWriter,
        LIMITS.max_frame_bytes,
        std::sync::Arc::new(super::ByteBudget::new(LIMITS.max_total_bytes)),
    )
    .expect("writer worker starts");
    let grace = Duration::from_millis(80);
    let started = Instant::now();
    let error = write_frame_control::<String, String, String>(
        &writer,
        Envelope {
            protocol: PROTOCOL.to_owned(),
            id: 1,
            kind: Kind::Cancel,
            body: serde_json::json!({"id": 1}),
        },
        grace,
    )
    .expect_err("blocked control write is bounded");
    assert!(matches!(error, PluginError::WriterUnresponsive));
    assert!(started.elapsed() >= Duration::from_millis(60));
    assert!(started.elapsed() < Duration::from_millis(250));
    drop(writer);
    assert!(super::join_thread_within(&worker, Duration::from_secs(1)));
    worker
        .join()
        .expect("worker exits after its bounded fake write");
}

/// Trace: FR-013-AC-7, TC-024; charge hello, requests and results to one session budget.
#[cfg(unix)]
#[test]
fn session_shares_aggregate_byte_budget_across_directions() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("echo")];
    let mut limits = session_limits();
    limits.frames.max_total_bytes = 400;
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits,
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello fits within the shared run budget");
    let request = TestRequest {
        items: vec!["x".repeat(160)],
    };
    let error = session
        .request(&request, &cancel, |_manifest, _result: &TestResult| {
            Ok::<(), String>(())
        })
        .expect_err("the response exceeds the combined hello/request/response budget");
    assert!(matches!(
        error.primary_cause(),
        PluginError::Frame(FrameError::RunTooLarge { .. })
    ));
}

/// Trace: FR-013-AC-7, TC-024; reject frames sent after the request result.
#[cfg(unix)]
#[test]
fn session_rejects_extra_frame_after_result() {
    let cancel = Cancel::new();
    let executable =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extra-frame-plugin.py");
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &[],
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    session
        .request(
            &test_request(),
            &cancel,
            |_manifest, _result: &TestResult| Ok::<(), String>(()),
        )
        .expect("the primary result is valid");
    let error = session
        .shutdown()
        .expect_err("post-result frames are rejected");
    assert!(matches!(
        error.primary_cause(),
        PluginError::UnexpectedFrame
    ));
}
/// Trace: FR-013-AC-9, FR-013-AC-10, TC-026; clean shutdown kills descendants with detached standard streams.
#[cfg(unix)]
#[test]
fn clean_shutdown_terminates_detached_stdio_descendant() {
    let cancel = Cancel::new();
    let executable = failure_fixture();
    let arguments = [OsString::from("detached-stdio")];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    )
    .expect("hello is admitted");
    session
        .request(
            &test_request(),
            &cancel,
            |_manifest, _result: &TestResult| Ok::<(), String>(()),
        )
        .expect("plugin returns a valid result");
    let started = Instant::now();
    session
        .shutdown()
        .expect("shutdown reaps detached descendants");
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(unix)]
/// Trace: FR-013-AC-6, TC-025.
#[test]
fn request_timeout_rejects_a_reply_arriving_inside_the_receive_wait() {
    let parent = Cancel::new();
    let executable = echo_fixture();
    let arguments = [OsString::from("delay-result"), OsString::from("210")];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &parent,
        },
        |_| Ok(()),
    )
    .expect("real delayed provider admitted");
    let mut received = false;
    let error = session
        .request_with_timeout(
            &test_request(),
            &parent,
            Duration::from_millis(200),
            |_, result: &TestResult| {
                received = true;
                assert_eq!(result.items, ["item-1"]);
                Ok::<(), String>(())
            },
        )
        .expect_err("a ready frame after the deadline must not win the wait");
    assert!(
        received,
        "the regression must reach the actual delayed result frame"
    );
    assert!(
        matches!(error.primary_cause(), PluginError::TimedOut),
        "{error:?}"
    );
    assert_eq!(
        parent.cause(),
        None,
        "provider timeout must leave the run live"
    );
    assert!(!parent.poll());
    let next = session.request(&test_request(), &parent, |_, _: &TestResult| {
        Ok::<(), String>(())
    });
    assert!(
        matches!(next, Err(PluginError::SessionClosed)),
        "stopped child must be reaped"
    );
    let mut independent = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &[],
            limits: session_limits(),
            cancel: &parent,
        },
        |_| Ok(()),
    )
    .expect("independent provider still starts under the original run token");
    let result = independent
        .request(&test_request(), &parent, |_, _: &TestResult| {
            Ok::<(), String>(())
        })
        .expect("independent request completes");
    assert_eq!(result.items, ["item-1"]);
    independent
        .shutdown()
        .expect("independent session closes normally");
}

#[cfg(unix)]
/// Trace: FR-013-AC-5, FR-013-AC-6, TC-025.
#[test]
fn request_timeout_preserves_parent_cancellation_over_a_late_ready_reply() {
    let parent = Cancel::new();
    let executable = echo_fixture();
    let arguments = [OsString::from("delay-result"), OsString::from("210")];
    let mut session = PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &executable,
            arguments: &arguments,
            limits: session_limits(),
            cancel: &parent,
        },
        |_| Ok(()),
    )
    .expect("real delayed provider admitted");
    let mut received = false;
    let error = session
        .request_with_timeout(
            &test_request(),
            &parent,
            Duration::from_millis(200),
            |_, _: &TestResult| {
                received = true;
                parent.cancel(CancelCause::Requested);
                Ok::<(), String>(())
            },
        )
        .expect_err("parent cancellation wins over a late ready frame and provider timeout");
    assert!(received, "the provider's actual result reaches validation");
    assert_eq!(parent.cause(), Some(CancelCause::Requested));
    assert!(
        matches!(error.primary_cause(), PluginError::Cancelled),
        "{error:?}"
    );
    let next = session.request(&test_request(), &Cancel::new(), |_, _: &TestResult| {
        Ok::<(), String>(())
    });
    assert!(
        matches!(next, Err(PluginError::SessionClosed)),
        "cancelled child must be reaped"
    );
}

/// A scratch tree holding the empty files and directories named, removed
/// on drop.
#[cfg(unix)]
struct Tree(PathBuf);

#[cfg(unix)]
impl Tree {
    fn new(name: &str, directories: &[&str], files: &[&str]) -> Self {
        let root =
            std::env::temp_dir().join(format!("launcher-path-{}-{name}", std::process::id()));
        for directory in directories {
            std::fs::create_dir_all(root.join(directory)).expect("scratch directory");
        }
        for file in files {
            std::fs::write(root.join(file), b"").expect("scratch file");
        }
        Self(root)
    }

    /// The launcher chosen for a host in `host`, relative to the tree.
    fn launcher(&self, host: &str) -> PathBuf {
        super::launcher_path(&self.0.join(host))
            .strip_prefix(&self.0)
            .expect("a path inside the tree")
            .to_path_buf()
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        // Best effort: a leftover scratch tree does not change a result.
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[cfg(unix)]
#[test]
fn an_installed_sibling_launcher_takes_precedence() {
    let tree = Tree::new(
        "sibling",
        &["debug/deps"],
        &[
            "debug/.cargo-lock",
            "debug/fsl-plugin-launch",
            "debug/deps/fsl-plugin-launch",
        ],
    );
    assert_eq!(
        tree.launcher("debug/deps"),
        Path::new("debug/deps/fsl-plugin-launch")
    );
}

#[cfg(unix)]
#[test]
fn a_cargo_deps_directory_uses_the_profile_launcher() {
    let tree = Tree::new("deps", &["debug/deps"], &["debug/.cargo-lock"]);
    assert_eq!(
        tree.launcher("debug/deps"),
        Path::new("debug/fsl-plugin-launch")
    );
    let plain = Tree::new("plain-deps", &["app/deps"], &[]);
    assert_eq!(
        plain.launcher("app/deps"),
        Path::new("app/deps/fsl-plugin-launch")
    );
}

#[cfg(unix)]
#[test]
fn a_cargo_build_out_directory_uses_the_profile_launcher() {
    let tree = Tree::new(
        "out",
        &[
            "debug/build/pkg/hash/out",
            "debug/build/pkg/hash/fingerprint",
        ],
        &["debug/.cargo-lock"],
    );
    assert_eq!(
        tree.launcher("debug/build/pkg/hash/out"),
        Path::new("debug/fsl-plugin-launch")
    );
}

#[cfg(unix)]
#[test]
fn a_non_cargo_build_out_directory_keeps_the_sibling_launcher() {
    let host = "opt/build/fsl/1.0/out";
    let sibling = Path::new("opt/build/fsl/1.0/out/fsl-plugin-launch");
    // No Cargo marker, then each marker without the other.
    let bare = Tree::new("bare", &[host], &[]);
    assert_eq!(bare.launcher(host), sibling);
    let lock_only = Tree::new("lock-only", &[host], &["opt/.cargo-lock"]);
    assert_eq!(lock_only.launcher(host), sibling);
    let fingerprint_only = Tree::new(
        "fingerprint-only",
        &[host, "opt/build/fsl/1.0/fingerprint"],
        &[],
    );
    assert_eq!(fingerprint_only.launcher(host), sibling);
}

/// A provider path that cannot be read is the provider's spawn failure,
/// with the operating system's reason, before any launcher starts.
#[ix_trace_rs::trace("TC-023", "FR-013-AC-1")]
#[test]
fn session_reports_an_unreadable_provider_path_as_its_spawn_failure() {
    let cancel = Cancel::new();
    let missing = std::env::temp_dir().join(format!("missing-provider-{}", std::process::id()));
    let error = match PluginSession::<TestManifest, serde_json::Value, String>::start(
        SessionStart {
            executable: &missing,
            arguments: &[],
            limits: session_limits(),
            cancel: &cancel,
        },
        |_manifest| Ok::<(), String>(()),
    ) {
        Ok(_) => panic!("a missing provider does not start"),
        Err(error) => error,
    };
    let PluginError::Spawn { path, source } = error.primary_cause() else {
        panic!("a missing provider is a spawn failure: {error:?}");
    };
    assert_eq!(path, &missing);
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
}

/// The launcher's exec failure, reported by its reserved status and stderr
/// line, becomes the provider's spawn failure with that OS error.
#[cfg(unix)]
#[ix_trace_rs::trace("TC-023", "FR-013-AC-1")]
#[test]
fn launcher_exec_failure_becomes_the_provider_spawn_failure() {
    use std::os::unix::process::ExitStatusExt;

    let failed = |status: i32, stderr: &str| -> PluginError<String, String, String> {
        super::launcher_exec_failure(
            PluginError::WithDiagnostics {
                cause: Box::new(PluginError::Exited(std::process::ExitStatus::from_raw(
                    status << 8,
                ))),
                stderr: stderr.as_bytes().to_vec(),
                stderr_truncated: false,
                capture_error: None,
                process_tree_cleanup_failed: false,
                reader_join_failed: false,
                writer_join_failed: false,
            },
            Path::new("/providers/plugin"),
        )
    };
    let line = format!("{}13\n", super::LAUNCH_EXEC_FAILURE_PREFIX);
    let error = failed(super::LAUNCH_EXEC_FAILURE_STATUS, &line);
    let PluginError::Spawn { path, source } = error.primary_cause() else {
        panic!("the exec failure is the provider's spawn failure: {error:?}");
    };
    assert_eq!(path, Path::new("/providers/plugin"));
    assert_eq!(source.raw_os_error(), Some(13));
    // Another status, or the status without the line, stays an early exit.
    for (status, stderr) in [(1, line.as_str()), (super::LAUNCH_EXEC_FAILURE_STATUS, "")] {
        assert!(matches!(
            failed(status, stderr).primary_cause(),
            PluginError::Exited(_)
        ));
    }
}
