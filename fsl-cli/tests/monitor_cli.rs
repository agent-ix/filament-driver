// SPDX-License-Identifier: AGPL-3.0-or-later
//! `fsl monitor` (FR-025, TC-039): the verb streams one event per clause status
//! change as each record arrives, then the summary, and exits with FSL's code.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use filament_exact::Cancel;
use fsl_command::command::{monitor, CommandLimits, MonitorPreparationLimits, RunLimits};
use ix_trace_rs::trace;
use serde_json::{json, Value};

#[path = "common/test_provider_path.rs"]
mod test_provider_path;

const FSL: &str = env!("CARGO_BIN_EXE_fsl");
const INFINITE: &str = "filament.temporal.infinite-trace/v1";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fsl-monitor-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a test folder");
        let unit = format!(
            "language \"ix:native\" edition \"1-draft\";\n\
             profile i = \"{INFINITE}\";\n\
             record Reading {{ level: Int[0, 9]; }}\n\
             temporal Reaches using i over (r: Reading) clock \"steps\" on origin {{ eventually holds(r.level = 2) }}\n\
             temporal Never using i over (r: Reading) clock \"steps\" on origin {{ always holds(r.level < 2) }}\n"
        );
        std::fs::write(path.join("unit.native"), unit).expect("the unit");
        Self(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// A `native-monitor/1` request over the given clauses, written as `name`.
    fn request(&self, name: &str, clauses: &[&str]) -> PathBuf {
        let clauses: Vec<Value> = clauses.iter().map(|name| json!({"name": name})).collect();
        let request = json!({"format": "native-monitor/1", "request": {
            "models": [],
            "program": {"source": {"file": "unit.native", "authority": "agent-ix",
                "identity": "test:monitor-cli", "document": "MonitorCli",
                "formal_revision": 1}},
            "clauses": clauses, "trace": {"kind": "finite"}}});
        let path = self.path(name);
        std::fs::write(&path, request.to_string()).expect("a request");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn level(value: i64) -> String {
    json!({"observation": {"sample": {"level": {"integer": value.to_string()}}}}).to_string()
}

fn records(levels: &[i64]) -> Vec<String> {
    let mut lines: Vec<String> = levels.iter().copied().map(level).collect();
    lines.push(json!({"end": true}).to_string());
    lines
}

fn fsl_with_stdin(arguments: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(FSL)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fsl");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(error)
            }
        })
        .expect("write records");
    child.wait_with_output().expect("fsl output")
}

fn json_lines(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect()
}

fn output_with_stdin_open(mut child: Child) -> Output {
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().expect("check fsl status").is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "fsl did not exit while stdin was open: {:?}",
                child.wait_with_output()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().expect("fsl output")
}

/// The events and summary `command::monitor` gives in process, canonically encoded.
fn library_lines(request: &Path, lines: &[String]) -> (Vec<String>, u8) {
    let mut encoded = Vec::new();
    let mut negotiate = filament_driver::AnalyzeNegotiation::fsl().expect("the engines register");
    let summary = monitor(
        request,
        lines.iter().map(|line| Ok(line.clone().into_bytes())),
        &mut |event| encoded.push(canonical(event.as_value())),
        fsl_command::command::MonitorProviders {
            negotiate: &mut negotiate,
            providers: filament_driver::run_engines(Vec::new())
                .expect("the hybrid engine registers"),
            options: &fsl_analyze::provider::ProviderOptions::default(),
        },
        RunLimits::default(),
        &CommandLimits::monitor(MonitorPreparationLimits {
            work: u64::MAX,
            storage: 268_435_456,
        }),
        &Cancel::new(),
    )
    .expect("the stream runs");
    encoded.push(canonical(summary.as_value()));
    (encoded, summary.exit_code)
}

fn canonical(value: &Value) -> String {
    ix_cli_kit::json::encode_canonical(value, false).expect("canonical JSON")
}

fn batch_result(request: &Path) -> fsl_command::command::RunResult {
    let mut negotiation = filament_driver::AnalyzeNegotiation::fsl().expect("the engines register");
    let mut run = fsl_command::command::RunRequest::new(request, &mut negotiation);
    run.providers = filament_driver::run_engines(Vec::new()).expect("the hybrid registers");
    fsl_command::command::run(&mut run).expect("the batch runs")
}

fn run_binary(request: &Path, format: Option<&str>) -> Output {
    let mut command = Command::new(FSL);
    command.arg("run").arg(request);
    if let Some(format) = format {
        command.args(["--format", format]);
    }
    command.output().expect("run the fsl binary")
}

#[test]
#[trace("FR-002-AC-46")]
fn run_and_monitor_route_observation_preserves_public_output() {
    let folder = Folder::new("route-observation");
    let trace = records(&[0, 1, 2]).join("\n");
    std::fs::write(folder.path("records.jsonl"), &trace).expect("records");
    let request = folder.request("monitor.json", &["Reaches"]);
    let mut document: Value =
        serde_json::from_slice(&std::fs::read(&request).expect("request bytes")).expect("request");
    document["request"]["records"] = json!("records.jsonl");
    std::fs::write(&request, document.to_string()).expect("batch record path");
    let request = request.to_str().expect("request path");

    for operation in ["run", "monitor"] {
        let plain = fsl_with_stdin(&[operation, request, "--format", "json"], &trace);
        let diagnostic = fsl_with_stdin(
            &[operation, request, "--format", "json", "--observe-routes"],
            &trace,
        );
        assert_eq!(plain.status.code(), Some(0), "{plain:?}");
        assert!(plain.stderr.is_empty(), "{plain:?}");
        assert_eq!(
            diagnostic.status.code(),
            plain.status.code(),
            "{diagnostic:?}"
        );
        assert_eq!(diagnostic.stdout, plain.stdout);
        assert_eq!(
            serde_json::from_slice::<Value>(&diagnostic.stderr).expect("one route receipt"),
            json!({
                "format": "filament-command-route-observation/1",
                "operation": operation,
                "method": "monitor_session",
                "storage": "clause_state_journal",
            })
        );
    }
}

#[trace("FR-002-AC-42")]
#[test]
fn run_batch_keeps_every_event_and_summary_for_success_violation_pending_and_refusal() {
    let cases = [
        (
            "success",
            "Reaches",
            records(&[0, 1, 2]),
            0,
            "success",
            true,
            0,
            vec![0_usize, 2],
            "run: success (exit 0)\n",
        ),
        (
            "violation",
            "Never",
            records(&[0, 1, 2]),
            10,
            "violation",
            true,
            0,
            vec![0, 2],
            "run: violation (exit 10)\n",
        ),
        (
            "pending",
            "Reaches",
            vec![level(0), level(1)],
            0,
            "pending",
            false,
            0,
            vec![0],
            "run: pending (exit 0)\n",
        ),
        (
            "refusal",
            "Reaches",
            vec![
                level(0),
                json!({"bogus": 1}).to_string(),
                level(2),
                json!({"end": true}).to_string(),
            ],
            0,
            "success",
            true,
            1,
            vec![0, 1, 2],
            "run: success (exit 0)\n",
        ),
    ];
    for (name, clause, lines, exit, category, settled, refused, record_order, header) in cases {
        let folder = Folder::new(&format!("run-batch-{name}"));
        let live = folder.request("live.json", &[clause]);
        let input = folder.path("records.jsonl");
        std::fs::write(&input, lines.join("\n")).expect("the records");
        let mut request: Value = serde_json::from_slice(&std::fs::read(&live).unwrap()).unwrap();
        request["request"]["records"] = json!("records.jsonl");
        let batch = folder.path("batch.json");
        std::fs::write(&batch, request.to_string()).expect("the batch request");

        let owner = batch_result(&batch);
        assert_eq!(owner.exit_code, exit, "{name}");
        let owner_category = owner
            .outcome
            .as_ref()
            .expect("the typed batch summary")
            .category();
        assert_eq!(owner_category.as_str(), category, "{name}: typed category");
        assert_eq!(owner_category.exit_code(), exit, "{name}: summary exit");
        let output = run_binary(&batch, Some("json"));
        assert_eq!(
            output.status.code(),
            Some(i32::from(exit)),
            "{name}: {output:?}"
        );
        assert!(output.stderr.is_empty(), "{name}: {output:?}");
        assert_eq!(
            output.stdout,
            format!("{}\n", canonical(owner.value.as_value())).as_bytes(),
            "{name}: complete owner value"
        );
        let document: Value = serde_json::from_slice(&output.stdout).expect("one batch document");
        assert_eq!(document["format"], "filament.monitor-run/1", "{name}");
        let events = document["events"].as_array().expect("events");
        assert_eq!(events.len(), record_order.len(), "{name}: {events:?}");
        for (record, event) in record_order.iter().zip(events) {
            assert_eq!(event["record"], *record, "{name}: event order");
            assert_eq!(event["format"], "filament.monitor-event/1", "{name}");
        }
        let summary = &document["summary"];
        assert_eq!(summary["format"], "filament.monitor-summary/1", "{name}");
        assert_eq!(summary["records"], lines.len(), "{name}");
        assert_eq!(summary["refused"], refused, "{name}");
        assert_eq!(summary["clauses"][0]["clause"], clause, "{name}");
        assert_eq!(
            summary["clauses"][0]["category"], category,
            "{name}: {summary}"
        );
        assert_eq!(summary["clauses"][0]["settled"], settled, "{name}");
        assert_eq!(events.last().unwrap()["category"], category, "{name}");
        if name == "refusal" {
            assert_eq!(events[1]["category"], "refusal");
            assert_eq!(events[1]["clause"], Value::Null);
            assert_eq!(events[1]["disposition"]["member"], "bogus");
        }

        let monitor = Command::new(FSL)
            .arg("monitor")
            .arg(&live)
            .arg("--input")
            .arg(&input)
            .output()
            .expect("the same live stream");
        assert_eq!(
            monitor.status.code(),
            Some(i32::from(exit)),
            "{name}: {monitor:?}"
        );
        assert!(monitor.stderr.is_empty(), "{name}: {monitor:?}");
        let expected_text = format!(
            "{header}{}",
            String::from_utf8(monitor.stdout).expect("monitor text")
        );
        for format in [None, Some("text")] {
            let output = run_binary(&batch, format);
            assert_eq!(
                output.status.code(),
                Some(i32::from(exit)),
                "{name}: {output:?}"
            );
            assert!(output.stderr.is_empty(), "{name}: {output:?}");
            assert_eq!(
                output.stdout,
                expected_text.as_bytes(),
                "{name}: {format:?}"
            );
        }
    }
}

#[trace("FR-002-AC-42", "FR-002-AC-3")]
#[test]
fn run_function_and_clause_keep_their_lifecycle_outcome() {
    let folder = Folder::new("run-other-routes");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ir608-run.fsl");
    let base = json!({"models": [], "program": {"source": {"file": source,
        "authority": "issuer", "identity": "document", "document": "RunOtherRoutes", "formal_revision": 1}}});
    std::fs::write(folder.path("current.json"), json!({"format":"filament.state.snapshot/v1", "identity":{"authority":"issuer", "identity":"current"}, "observation":"current", "populations":[]}).to_string()).unwrap();
    for clause in [false, true] {
        let mut request = base.clone();
        if clause {
            request["clause"] = json!({"selection":{"function":{"name":"yes", "arguments":[], "snapshot":"current"}}, "observations":{"current":"current.json"}});
        } else {
            request["call"] = json!({"function":"yes", "arguments":[]});
        }
        let path = folder.path(if clause {
            "clause.json"
        } else {
            "function.json"
        });
        std::fs::write(
            &path,
            json!({"format":"native-run/1", "request":request}).to_string(),
        )
        .unwrap();
        let owner = batch_result(&path);
        let outcome = owner.outcome.expect("ordinary routes retain an outcome");
        let output = run_binary(&path, Some("json"));
        let mut expected = fsl_command::outcome_format::outcome_document_bytes(&outcome).unwrap();
        expected.push(b'\n');
        assert_eq!(output.status.code(), Some(0), "clause={clause}: {output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(output.stdout, expected, "clause={clause}");
        let document: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["format"], "filament-outcome/1");
        assert_eq!(
            document["operation"],
            if clause { "monitor" } else { "execute" }
        );
        assert!(document.get("events").is_none());
    }
}

#[trace("FR-002-AC-3", "FR-002-AC-42")]
#[test]
fn run_monitor_request_error_before_a_batch_document_keeps_the_outcome() {
    let folder = Folder::new("run-batch-request-error");
    let request = folder.request("missing-records.json", &["Reaches"]);
    let mut negotiation = filament_driver::AnalyzeNegotiation::fsl().expect("the engines register");
    let mut run = fsl_command::command::RunRequest::new(&request, &mut negotiation);
    let error =
        fsl_command::command::run(&mut run).expect_err("the batch records member is required");
    let outcome = error.outcome_document();
    let mut expected = fsl_command::outcome_format::outcome_document_bytes(&outcome).unwrap();
    expected.push(b'\n');
    let output = run_binary(&request, Some("json"));
    assert_eq!(output.status.code(), Some(20), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(output.stdout, expected);
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["format"], "filament-outcome/1");
    assert_eq!(document["category"], "refusal");
    assert!(document.get("events").is_none());
}

fn stdout_lines(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[trace("TC-039", "FR-025-AC-1")]
#[test]
fn a_recorded_trace_streams_events_then_the_summary_with_the_verdict_exit() {
    let folder = Folder::new("verdict");
    let violated = folder.request("violated.json", &["Reaches", "Never"]);
    let output = fsl_with_stdin(
        &["monitor", violated.to_str().unwrap(), "--format", "json"],
        &records(&[0, 1, 2, 1]).join("\n"),
    );
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    let lines = json_lines(&output);
    let (summary, events) = lines.split_last().expect("lines");
    assert_eq!(summary["format"], "filament.monitor-summary/1", "{summary}");
    assert!(!events.is_empty());
    assert!(events
        .iter()
        .all(|event| event["format"] == "filament.monitor-event/1"));
    assert!(
        events.iter().any(|event| event["clause"] == "Never"
            && event["record"] == 2
            && event["settled"] == true
            && event["category"] == "violation"),
        "{events:?}"
    );

    let holding = folder.request("holding.json", &["Never"]);
    let output = fsl_with_stdin(
        &["monitor", holding.to_str().unwrap(), "--format", "json"],
        &records(&[0, 1, 0]).join("\n"),
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let lines = json_lines(&output);
    assert_eq!(
        lines.last().unwrap()["format"],
        "filament.monitor-summary/1"
    );
}

#[trace("TC-039", "FR-025-AC-2")]
#[test]
fn the_events_and_summary_equal_command_monitor_byte_for_byte() {
    let folder = Folder::new("parity");
    let request = folder.request("request.json", &["Reaches", "Never"]);
    let lines = records(&[0, 1, 2, 1]);
    let (expected, expected_exit) = library_lines(&request, &lines);
    let output = fsl_with_stdin(
        &["monitor", request.to_str().unwrap(), "--format", "json"],
        &lines.join("\n"),
    );
    assert_eq!(stdout_lines(&output), expected);
    assert_eq!(output.status.code(), Some(i32::from(expected_exit)));
}

#[trace("TC-039", "FR-025-AC-3")]
#[test]
fn a_bad_request_is_refused_before_any_record_with_exit_20() {
    let folder = Folder::new("refused");
    let unknown = folder.request("unknown.json", &["Absent"]);
    let output = fsl_with_stdin(
        &["monitor", unknown.to_str().unwrap(), "--format", "json"],
        &records(&[0, 1]).join("\n"),
    );
    assert_eq!(output.status.code(), Some(20), "{output:?}");
    let lines = json_lines(&output);
    assert_eq!(lines.len(), 1, "only the envelope: {lines:?}");
    assert_eq!(lines[0]["operation"], "monitor", "{}", lines[0]);
    assert_eq!(lines[0]["category"], "refusal", "{}", lines[0]);

    std::fs::write(folder.path("garbage.json"), "not json").unwrap();
    let output = fsl_with_stdin(
        &["monitor", folder.path("garbage.json").to_str().unwrap()],
        "",
    );
    assert_eq!(output.status.code(), Some(20), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("monitor: refusal (exit 20)"), "{text}");

    let missing = fsl_with_stdin(&["monitor"], "");
    assert_eq!(missing.status.code(), Some(20));
    assert!(missing.stderr.is_empty(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stdout).contains("usage: fsl monitor"));
}

const PROVIDER_BACKEND: &str = "fsl.test-recording-provider";

/// FR-025-AC-4 (TC-044, FSL FR-644-AC-8 and AC-11): `fsl monitor` accepts
/// `--provider-config` and `--provider-limit`, starts the configured test
/// plugin, and FSL routes the request's `items` to it before the first
/// record: the events equal the run's without `items` and without the
/// option, the summary carries each item `proved` by the plugin, `trusted`,
/// and the registry naming it. The limit reaches the plugin's request, a
/// request without `items` sends the plugin nothing, and no option is
/// refused.
#[trace("TC-044", "FR-025-AC-4")]
#[test]
fn provider_config_routes_the_request_items_to_the_started_plugin() {
    let folder = Folder::new("providers");
    let unit = std::fs::read_to_string(folder.path("unit.native")).expect("the unit");
    // A profile line precedes the declarations.
    let mut unit = unit.replacen(
        "profile i = ",
        "profile v = \"filament.value.complete/v1\";\nprofile i = ",
        1,
    );
    unit.push_str("function Even using v(n: Integer): Boolean pure { n * 2 - n = n }\n");
    std::fs::write(folder.path("unit.native"), unit).expect("the unit with Even");
    let plain = folder.request("plain.json", &["Reaches", "Never"]);
    let mut request: Value =
        serde_json::from_slice(&std::fs::read(&plain).expect("the request")).expect("json");
    request["request"]["items"] =
        json!([{"claim": "Even", "kind": "value-validity", "backend": PROVIDER_BACKEND}]);
    let routed = folder.path("monitor.json");
    std::fs::write(&routed, request.to_string()).expect("the routed request");
    let log = folder.path("requests.log");
    let config = folder.path("providers.json");
    std::fs::write(
        &config,
        json!({"format": "filament.provider-config/v1", "providers": [{
            "path": test_provider_path::executable(),
            "arguments": [PROVIDER_BACKEND, "unbounded", "proved", log.to_str().unwrap()]}]})
        .to_string(),
    )
    .expect("the provider configuration");
    let input = folder.path("records.jsonl");
    std::fs::write(&input, records(&[0, 1, 2, 1, 0]).join("\n")).expect("the records");
    let run = |request: &Path, options: &[&str], format| {
        Command::new(FSL)
            .arg("monitor")
            .arg(request)
            .args(options)
            .arg("--input")
            .arg(&input)
            .args(["--format", format])
            .output()
            .expect("run fsl monitor")
    };
    let config_arguments = ["--provider-config", config.to_str().unwrap()];
    let bare = run(&plain, &[], "json");
    assert_eq!(bare.status.code(), Some(10), "{bare:?}");
    let bare_lines = json_lines(&bare);
    let (_, bare_events) = bare_lines.split_last().expect("a summary line");

    let output = run(&routed, &config_arguments, "json");
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("QSL-2132"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("QSL-2132"));
    let lines = json_lines(&output);
    let (summary, events) = lines.split_last().expect("a summary line");
    assert_eq!(events, bare_events);
    let items = summary["items"]
        .as_array()
        .unwrap_or_else(|| panic!("a summary `items` member: {summary}"));
    assert!(!items.is_empty(), "{summary}");
    for item in items {
        assert_eq!(item["record"]["result"], "proved", "{item}");
        assert_eq!(item["record"]["backend"], PROVIDER_BACKEND, "{item}");
        assert_eq!(item["record"]["certification"], "trusted", "{item}");
        assert_eq!(item["checking"], "not-checked", "{item}");
    }
    assert!(
        summary["registry"]
            .as_array()
            .is_some_and(|registry| registry
                .iter()
                .any(|row| row["backend"] == PROVIDER_BACKEND)),
        "{summary}"
    );
    assert!(!std::fs::read_to_string(&log)
        .expect("the plugin logged its request")
        .is_empty());

    let text = run(&routed, &config_arguments, "text");
    assert_eq!(text.status.code(), Some(10), "{text:?}");
    assert!(stdout_lines(&text)
        .iter()
        .any(|line| line == "item 0: Even proved checking=not-checked"));

    std::fs::remove_file(&log).expect("the request log");
    let limited = run(
        &routed,
        &[
            "--provider-config",
            config.to_str().unwrap(),
            "--provider-limit",
            "deadline_ms=4096",
        ],
        "json",
    );
    assert_eq!(limited.status.code(), Some(10), "{limited:?}");
    let logged = std::fs::read_to_string(&log).expect("the plugin logged its request");
    let sent: Value = serde_json::from_str(&logged).expect("a logged request body");
    assert_eq!(sent["request"]["deadline_ms"], 4096, "{sent}");

    std::fs::remove_file(&log).expect("the request log");
    let without = run(&plain, &config_arguments, "json");
    assert_eq!(without.status.code(), Some(10), "{without:?}");
    assert!(
        !std::fs::read_to_string(&log).is_ok_and(|requests| !requests.is_empty()),
        "a request without items sent the plugin a request"
    );
    assert_eq!(json_lines(&without), bare_lines);
}

#[trace("TC-039", "FR-025-AC-5")]
#[test]
fn a_bad_record_becomes_a_refusal_event_and_the_stream_continues() {
    let folder = Folder::new("badrecord");
    let request = folder.request("request.json", &["Reaches", "Never"]);
    let mut lines = records(&[0, 1, 2]);
    lines.insert(
        1,
        json!({"observation": {"sample": {"level": {"integer": "0"}}}, "bogus": 1}).to_string(),
    );
    let output = fsl_with_stdin(
        &["monitor", request.to_str().unwrap(), "--format", "json"],
        &lines.join("\n"),
    );
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    let all = json_lines(&output);
    let refusal = all
        .iter()
        .find(|event| event["category"] == "refusal")
        .unwrap_or_else(|| panic!("a refusal event: {all:?}"));
    assert_eq!(refusal["record"], 1, "{refusal}");
    let summary = all.last().unwrap();
    assert_eq!(summary["refused"], 1, "{summary}");
    let (expected, _) = library_lines(&request, &lines);
    assert_eq!(stdout_lines(&output), expected);
}

#[trace("TC-039", "FR-025-AC-6", "FR-025-AC-11")]
#[test]
fn each_event_is_written_before_the_next_record_is_sent() {
    let folder = Folder::new("live");
    let request = folder.request("request.json", &["Never"]);
    let alerts = folder.path("alerts.jsonl");
    let existing = "existing log entry\n";
    std::fs::write(&alerts, existing).expect("pre-existing alert file");
    let mut child = Command::new(FSL)
        .args(["monitor", request.to_str().unwrap(), "--format", "json"])
        .arg("--alerts")
        .arg(&alerts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fsl");
    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let wait = Duration::from_secs(60);
    // Record 1 settles `Never`; its event must arrive while stdin is still open.
    for line in [level(0), level(2)] {
        writeln!(stdin, "{line}").expect("send a record");
    }
    let first_alert = loop {
        let line = receiver
            .recv_timeout(wait)
            .expect("an event before stdin closes");
        let event: Value = serde_json::from_str(&line).expect("an event line");
        if event["clause"] == "Never" && event["settled"] == true {
            assert_eq!(event["category"], "violation");
            break line;
        }
    };
    let mut expected = format!("{existing}{first_alert}\n");
    assert_eq!(std::fs::read_to_string(&alerts).unwrap(), expected);

    for level in [level(3), level(1), level(4)] {
        writeln!(stdin, "{level}").expect("send a later record");
    }
    drop(stdin);
    loop {
        let line = receiver
            .recv_timeout(wait)
            .expect("an event or the summary");
        let document: Value = serde_json::from_str(&line).expect("a JSON line");
        if document["format"] == "filament.monitor-summary/1" {
            assert_eq!(document["checked"], 5);
            assert_eq!(document["violations"], 3);
            assert_eq!(document["gaps"], 0);
            break;
        }
        if document["settled"] == true && document["category"] == "violation" {
            expected.push_str(&line);
            expected.push('\n');
        }
    }
    assert_eq!(child.wait().expect("exit").code(), Some(10));
    assert_eq!(expected.lines().count(), 4);
    assert_eq!(std::fs::read_to_string(&alerts).unwrap(), expected);
}

#[trace("TC-039", "FR-025-AC-12")]
#[test]
fn an_unopenable_alerts_path_refuses_while_stdin_is_open() {
    let folder = Folder::new("alerts-open");
    let request = folder.request("request.json", &["Never"]);
    let mut child = Command::new(FSL)
        .args(["monitor", request.to_str().unwrap(), "--format", "json"])
        .arg("--alerts")
        .arg(folder.path("missing/alerts"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fsl");
    let stdin = child.stdin.take().expect("stdin");
    let output = output_with_stdin_open(child);
    drop(stdin);
    assert_eq!(output.status.code(), Some(20), "{output:?}");
    let lines = json_lines(&output);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["category"], "refusal");
    assert!(lines[0].to_string().contains("--alerts"), "{lines:?}");
}

#[cfg(target_os = "linux")]
#[trace("TC-039", "FR-025-AC-11")]
#[test]
fn a_fifo_receives_a_text_alert_with_stdout_closed() {
    let folder = Folder::new("alerts-fifo");
    let request = folder.request("request.json", &["Never"]);
    let path = folder.path("alerts.fifo");
    assert!(Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    let fifo = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("open both ends of the test FIFO");
    let mut child = Command::new(FSL)
        .args(["monitor", request.to_str().unwrap(), "--alerts"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fsl");
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().expect("stdin");
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(fifo).read_line(&mut line).map(|_| line);
        let _ = send.send(result);
    });
    writeln!(stdin, "{}", level(2)).expect("send the breach");
    let line = receive
        .recv_timeout(Duration::from_secs(60))
        .expect("alert while stdin is open")
        .expect("read the alert");
    assert_eq!(line, "0 Never violation settled checking=not-checked\n");
    drop(stdin);
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(10));
}

#[cfg(target_os = "linux")]
#[trace("TC-039", "FR-025-AC-9")]
#[test]
fn a_signal_ends_an_open_stream_while_its_alert_fifo_is_full() {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let folder = Folder::new("full-alert-fifo");
    let request = folder.request("request.json", &["Never"]);
    let fifo_path = folder.path("alerts.fifo");
    assert!(Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .unwrap()
        .success());
    let mut fifo = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&fifo_path)
        .unwrap();
    for block in [&[0; 4096][..], &[0][..]] {
        loop {
            match fifo.write(block) {
                Ok(0) => panic!("FIFO accepted no bytes"),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("prefill the FIFO: {error}"),
            }
        }
    }
    let mut child = Command::new(FSL)
        .arg("monitor")
        .arg(request)
        .args(["--format", "json", "--alerts"])
        .arg(fifo_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fsl");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    writeln!(stdin, "{}", level(2)).expect("send the breach");
    let mut event = String::new();
    stdout.read_line(&mut event).expect("read the violation");
    assert_eq!(
        serde_json::from_str::<Value>(&event).unwrap()["category"],
        "violation"
    );
    assert!(Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let output = output_with_stdin_open(child);
    drop(stdin);
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut summary = String::new();
    stdout
        .read_to_string(&mut summary)
        .expect("read the cancelled summary");
    let summary: Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(summary["format"], "filament.monitor-summary/1");
    assert_eq!(summary["cancelled"], "requested");
    assert_eq!(summary["records"], 1);
    assert_eq!(summary["violations"], 1);
}

#[cfg(target_os = "linux")]
#[trace("TC-039", "FR-025-AC-12")]
#[test]
fn an_alert_write_failure_ends_the_open_stream() {
    let folder = Folder::new("alerts-write");
    let request = folder.request("request.json", &["Never"]);
    let mut child = Command::new(FSL)
        .args([
            "monitor",
            request.to_str().unwrap(),
            "--format",
            "json",
            "--alerts",
            "/dev/full",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fsl");
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(stdin, "{}", level(2)).expect("send the breach");
    let output = output_with_stdin_open(child);
    drop(stdin);
    assert_eq!(output.status.code(), Some(30), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let lines = json_lines(&output);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["category"], "violation", "{lines:?}");
    assert_eq!(lines[1]["category"], "internal-failure", "{lines:?}");
    assert!(
        lines[1]["diagnostics"][0]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--alerts")),
        "{lines:?}"
    );
}

#[trace("TC-039", "FR-025-AC-13")]
#[test]
fn a_retention_limit_writes_an_incomplete_alert() {
    let folder = Folder::new("alerts-incomplete");
    let source = folder.path("unit.native");
    std::fs::write(
        source,
        "language \"ix:native\" edition \"1-draft\";\n\
         profile e = \"filament.temporal.event-position.false-extension/v1\";\n\
         record Reading { level: Int[0, 9]; }\n\
         temporal Recent using e over (r: Reading) clock \"events\" on origin {\
         always[0,9] (count where holds(r.level = 2) over past[0, 3] min_count 0 <= 1) }\n",
    )
    .unwrap();
    let request = folder.request("request.json", &["Recent"]);
    let mut wire: Value = serde_json::from_slice(&std::fs::read(&request).unwrap()).unwrap();
    wire["request"]["clocks"] =
        json!({"events":{"kind":"event_position","sequence_authority":"events"}});
    std::fs::write(&request, wire.to_string()).unwrap();
    let alerts = folder.path("alerts.jsonl");
    let output = fsl_with_stdin(
        &[
            "monitor",
            request.to_str().unwrap(),
            "--format",
            "json",
            "--alerts",
            alerts.to_str().unwrap(),
            "--limit",
            "monitor.retained_positions=2",
        ],
        &records(&[0, 1, 0]).join("\n"),
    );
    assert_eq!(output.status.code(), Some(22), "{output:?}");
    let lines = json_lines(&output);
    let summary = lines.last().unwrap();
    assert_eq!(
        summary["clauses"][0]["breaches_complete"], false,
        "{summary}"
    );
    let alert = lines
        .iter()
        .find(|line| line["category"] == "incomplete")
        .unwrap();
    assert_eq!(alert["settled"], true, "{alert}");
    assert_eq!(
        std::fs::read_to_string(alerts).unwrap(),
        canonical(alert) + "\n"
    );
}

#[trace("TC-039", "FR-025-AC-7")]
#[test]
fn input_file_and_standard_input_give_the_same_stream() {
    let folder = Folder::new("input");
    let request = folder.request("request.json", &["Reaches", "Never"]);
    let lines = records(&[0, 2]);
    let file = folder.path("records.jsonl");
    std::fs::write(&file, lines.join("\n")).unwrap();
    let from_file = Command::new(FSL)
        .args([
            "monitor",
            request.to_str().unwrap(),
            "--format",
            "json",
            "--input",
        ])
        .arg(&file)
        .output()
        .expect("run fsl");
    let from_stdin = fsl_with_stdin(
        &["monitor", request.to_str().unwrap(), "--format", "json"],
        &lines.join("\n"),
    );
    assert_eq!(from_file.stdout, from_stdin.stdout);
    assert_eq!(from_file.status.code(), from_stdin.status.code());
    let missing = Command::new(FSL)
        .args(["monitor", request.to_str().unwrap(), "--input"])
        .arg(folder.path("absent.jsonl"))
        .output()
        .expect("run fsl");
    assert_eq!(missing.status.code(), Some(20));
    assert!(missing.stderr.is_empty(), "no stderr: {missing:?}");
    let text = String::from_utf8_lossy(&missing.stdout);
    assert!(text.starts_with("monitor: refusal (exit 20)"), "{text}");
    assert!(text.contains("absent.jsonl"), "{text}");

    let missing = Command::new(FSL)
        .args([
            "monitor",
            request.to_str().unwrap(),
            "--format",
            "json",
            "--input",
        ])
        .arg(folder.path("absent.jsonl"))
        .output()
        .expect("run fsl");
    assert_eq!(missing.status.code(), Some(20));
    let lines = json_lines(&missing);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["operation"], "monitor");
    assert_eq!(lines[0]["category"], "refusal");
    assert!(
        lines[0].to_string().contains("absent.jsonl"),
        "{}",
        lines[0]
    );
}

#[trace("TC-039", "FR-025-AC-8")]
#[test]
fn text_mode_writes_event_lines_then_clause_lines_and_the_counts() {
    let folder = Folder::new("text");
    let request = folder.request("request.json", &["Reaches", "Never"]);
    let output = fsl_with_stdin(
        &["monitor", request.to_str().unwrap(), "--format", "text"],
        &records(&[0, 1, 2, 1]).join("\n"),
    );
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    assert_eq!(
        stdout_lines(&output),
        [
            "0 Reaches pending pending checking=not-checked",
            "0 Never pending pending checking=not-checked",
            "2 Reaches success settled checking=not-checked",
            "2 Never violation settled checking=not-checked",
            "Reaches success settled checking=not-checked",
            "Never violation settled checking=not-checked",
            "records 5 refused 0 checking=not-checked",
            "checked 4 violations 1 gaps 0",
        ]
    );
}

/// FR-025, FSL FR-624: SIGTERM or SIGINT while the record stream is still
/// open ends the run at once, with no further record read, as FSL's
/// cancelled monitor run: its original summary is the last line and the
/// process retains that summary's exit ranking rather than exiting by the signal.
#[trace("TC-039", "FR-025-AC-9")]
#[test]
fn a_signal_ends_an_open_stream_as_a_cancelled_run() {
    for signal in ["-TERM", "-INT"] {
        for (levels, exit) in [(&[0][..], 22), (&[0, 2][..], 10)] {
            let (status, lines, stderr) = signalled_stream(signal, "json", levels);
            assert_eq!(status, Some(exit), "{signal}: {lines:?}");
            assert!(stderr.is_empty(), "{signal}: {stderr:?}");
            for line in &lines {
                serde_json::from_str::<Value>(line).unwrap_or_else(|error| {
                    panic!("{signal}: one JSON document per line: {line}: {error}")
                });
            }
            let document: Value =
                serde_json::from_str(lines.last().expect("a last line")).expect("json");
            assert_eq!(
                document["format"], "filament.monitor-summary/1",
                "{signal}: {document}"
            );
            assert_eq!(document["cancelled"], "requested", "{signal}: {document}");
            let count = document["records"].as_u64().expect("admitted record count");
            assert_eq!(
                count,
                u64::try_from(levels.len()).unwrap(),
                "{signal}: {document}"
            );
            assert_eq!(document["refused"], 0, "{signal}: {document}");
            for event in &lines[..lines.len() - 1] {
                let event: Value = serde_json::from_str(event).expect("event JSON");
                assert_eq!(event["format"], "filament.monitor-event/1");
                assert!(event["record"].as_u64().expect("record index") < count);
            }
            assert!(
                lines.len() >= 2,
                "{signal}: events precede the admitted-prefix summary: {lines:?}"
            );
        }
    }
}

/// The text-mode twin: the events already written stay, the cancelled run's
/// original text summary follows on stdout, and stderr stays empty.
#[trace("TC-039", "FR-025-AC-9")]
#[test]
fn a_signal_in_text_mode_appends_the_original_summary_after_the_events() {
    for signal in ["-TERM", "-INT"] {
        for (levels, exit) in [(&[0][..], 22), (&[0, 2][..], 10)] {
            let (status, lines, stderr) = signalled_stream(signal, "text", levels);
            assert_eq!(status, Some(exit), "{signal}: {lines:?}");
            assert!(stderr.is_empty(), "{signal}: {stderr:?}");
            let summary = lines
                .iter()
                .position(|line| line.starts_with("Never "))
                .unwrap_or_else(|| panic!("{signal}: the text summary: {lines:?}"));
            assert!(
                summary > 0,
                "{signal}: an event precedes the summary: {lines:?}"
            );
            assert!(
                lines.iter().all(|line| !line.starts_with("monitor: ")),
                "{signal}: {lines:?}"
            );
            let observed = levels.len();
            assert_eq!(
                lines[lines.len() - 2],
                format!("records {observed} refused 0 checking=not-checked")
            );
            let violations = usize::from(exit == 10);
            assert_eq!(
                lines.last(),
                Some(&format!(
                    "checked {observed} violations {violations} gaps 0"
                )),
                "{signal}: {lines:?}"
            );
        }
    }
}

/// Run `fsl monitor` over an open stream, signal it after each supplied record's event
/// and return its exit code, stdout lines and stderr bytes.
fn signalled_stream(
    signal: &str,
    format: &str,
    levels: &[i64],
) -> (Option<i32>, Vec<String>, Vec<u8>) {
    {
        let folder = Folder::new(&format!("signal{signal}{format}"));
        let request = folder.request("request.json", &["Never"]);
        let mut child = Command::new(FSL)
            .args(["monitor", request.to_str().unwrap(), "--format", format])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn fsl");
        let mut stdin = child.stdin.take().expect("stdin");
        let mut stderr_pipe = child.stderr.take().expect("stderr");
        let stdout = child.stdout.take().expect("stdout");
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let wait = Duration::from_secs(60);
        let mut lines = Vec::new();
        for value in levels {
            writeln!(stdin, "{}", level(*value)).expect("send a record");
            lines.push(receiver.recv_timeout(wait).expect("the record's event"));
        }
        // Every supplied record has reached FSL; stdin stays open.
        let killed = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .expect("send the signal");
        assert!(killed.success());
        let status = child.wait().expect("exit");
        drop(stdin);
        let mut stderr = Vec::new();
        std::io::Read::read_to_end(&mut stderr_pipe, &mut stderr).expect("read stderr");
        lines.extend(receiver.iter());
        (status.code(), lines, stderr)
    }
}

#[trace(
    "FR-033-AC-2",
    "FR-033-AC-3",
    "FSpec-FR-834-AC-29",
    "FSpec-FR-834-AC-30",
    "FSpec-FR-834-AC-31"
)]
#[test]
fn event_position_monitor_generation_and_host_streams_agree() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    use sha2::{Digest, Sha256};

    const PROFILE: &str = "filament.temporal.event-position.false-extension/v1";
    const ARTIFACT: &str = "item-000000/artifact-000000";
    let folder = Folder::new("event-position-generated");
    std::fs::write(
        folder.path("unit.native"),
        format!(
            r#"language "ix:native" edition "1-draft";
profile e = "{PROFILE}";
record Reading {{ level: Int[0, 9]; }}
temporal RecordLimit using e over (r: Reading) clock "events" on origin {{
    always holds(r.level <= 2)
}}
temporal WindowLimit using e over (r: Reading) clock "events" on origin {{
    always[0,3] holds(r.level <= 2)
}}
"#
        ),
    )
    .unwrap();
    let program = json!({"source":{"file":"unit.native","authority":"agent-ix",
        "identity":"test:event-position-generated","document":"EventPosition",
        "formal_revision":1}});
    let clock = json!({"kind":"event_position","sequence_authority":"events"});
    let clocks = json!({"events":clock});
    let write_request = |name: &str, format: &str, request: Value| {
        std::fs::write(
            folder.path(name),
            json!({"format":format,"request":request}).to_string(),
        )
        .unwrap();
    };
    let cli = |verb: &str, request: &str, destination: Option<&str>| {
        let mut command = Command::new(FSL);
        command
            .current_dir(&folder.0)
            .args([verb, request, "--format", "json"]);
        if let Some(destination) = destination {
            command.args(["--output", destination]);
        }
        let output = command.output().expect("run fsl");
        let document: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {output:?}"));
        (output.status.code(), document)
    };
    write_request(
        "compile.json",
        "native-compile/1",
        json!({
            "models":[], "program":program, "clocks":clocks,
            "handoff":{"directory":"handoff","package_name":"test:event-position-generated",
                       "native_join":{"storage":16777216_u64}}
        }),
    );
    let (code, compiled) = cli("compile", "compile.json", None);
    assert_eq!(code, Some(0), "{compiled}");
    let handoff = fsl_command::checked_handoff::compile(&folder.path("handoff")).unwrap();
    let package = handoff.admitted();
    let bounds = filament_exact::Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        filament_exact::Cancel::new(),
    );
    let storage =
        filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 16_777_216);
    let rows =
        fsl_command::command::GeneratePackageRequirementRows::new(package, &bounds, &storage);
    let claim_identity = |name: &str| {
        let named = package
            .temporal_clause_names()
            .unwrap()
            .iter()
            .find(|row| row.name.as_ref() == name)
            .unwrap();
        let node = rows.node_key(&named.declaration).unwrap().unwrap();
        (node, named.occurrence)
    };

    let item =
        |claim| json!({"claim":claim,"kind":"temporal-satisfaction","target":"runtime-monitor"});
    let generate = |name, request, destination| {
        write_request(name, "native-generate/1", request);
        cli("generate", name, Some(destination))
    };
    let (code, from_source) = generate(
        "generate-source.json",
        json!({
            "models":[], "program":program, "clocks":clocks, "items":[item("RecordLimit")]
        }),
        "source",
    );
    assert_eq!(code, Some(0), "{from_source}");
    // Make both package requests prove that the handoff supplies their source.
    std::fs::rename(folder.path("unit.native"), folder.path("source.saved")).unwrap();
    let (code, from_package) = generate(
        "generate-package.json",
        json!({
            "models":[], "package":{"directory":"handoff"}, "items":[item("RecordLimit")]
        }),
        "package",
    );
    assert_eq!(code, Some(0), "{from_package}");
    let (code, explicit_window) = generate(
        "generate-window.json",
        json!({
            "models":[], "package":{"directory":"handoff"}, "items":[item("WindowLimit")]
        }),
        "window",
    );
    assert_eq!(code, Some(21), "{explicit_window}");
    let refused_item = &explicit_window["items"][0];
    assert_eq!(refused_item["result"], "unsupported", "{refused_item}");
    assert_eq!(refused_item["artifacts"], json!([]), "{refused_item}");
    assert!(refused_item["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("temporal window"));
    let (window_node, window_ordinal) = claim_identity("WindowLimit");
    let window_node =
        fsl_foundation::node_wire::node_key_to_json(&window_node, &bounds, &storage).unwrap();
    let window_occurrence =
        json!({"node":window_node.to_string(), "role":"claim", "ordinal":window_ordinal});
    assert_eq!(
        refused_item["diagnostics"][0]["locus"],
        json!({"kind":"occurrence", "occurrence":window_occurrence.to_string()}),
        "{refused_item}"
    );
    assert!(!folder.path(&format!("window/{ARTIFACT}")).exists());
    std::fs::rename(folder.path("source.saved"), folder.path("unit.native")).unwrap();

    let [artifact] = from_source["items"][0]["artifacts"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!("source must emit one artifact: {from_source}");
    };
    assert_eq!(from_package["items"][0]["artifacts"], json!([artifact]));
    assert_eq!(artifact["identity"], "runtime-monitor-0.rs");
    assert_eq!(artifact["kind"], "runtime-monitor");
    let generated = std::fs::read(folder.path(&format!("source/{ARTIFACT}"))).unwrap();
    assert_eq!(
        generated,
        std::fs::read(folder.path(&format!("package/{ARTIFACT}"))).unwrap()
    );
    assert_eq!(
        generated,
        URL_SAFE_NO_PAD
            .decode(artifact["bytes"].as_str().unwrap())
            .unwrap()
    );
    let [map] = artifact["source_map"].as_array().unwrap().as_slice() else {
        panic!("one whole-module source map: {artifact}");
    };
    assert_eq!(map["start"], 0);
    assert_eq!(map["end"], generated.len());
    let (record_node, record_ordinal) = claim_identity("RecordLimit");
    let record_node = record_node.to_identity_text(&bounds, &storage).unwrap();
    assert_eq!(map["node"], record_node.as_str(), "{map}");
    assert_eq!(
        map["occurrence"],
        format!("({}, claim, {record_ordinal})", record_node.as_str()),
        "{map}"
    );

    let checked = std::fs::read(folder.path("handoff/checked-package.json")).unwrap();
    let digest = format!("{:x}", Sha256::digest(checked));
    let executable = folder.path("generated-monitor");
    let harness = folder.path("source/cases.rs");
    std::fs::write(
        &harness,
        format!("#[path = {ARTIFACT:?}]\nmod generated;\n{EVENT_POSITION_MONITOR_CASES}"),
    )
    .unwrap();
    let output = Command::new("rustc")
        .args(["--edition=2024", "-D", "warnings"])
        .arg(&harness)
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(executable).arg(digest).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let embedded: Vec<u64> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(embedded, [1, 2, 3]);

    let run = |name: &str, trace: Value, state: Option<&str>, lines: &[String]| {
        let mut request = json!({
            "models":[], "program":program, "clocks":clocks,
            "clauses":[{"name":"RecordLimit"}], "trace":trace
        });
        if let Some(state) = state {
            request["state"] = json!(state);
        }
        write_request(name, "native-monitor/1", request);
        let path = folder.path(name);
        let output = fsl_with_stdin(
            &["monitor", path.to_str().unwrap(), "--format", "json"],
            &lines.join("\n"),
        );
        let mut events = json_lines(&output);
        let summary = events.pop().unwrap_or_else(|| panic!("{output:?}"));
        let positions = events
            .iter()
            .filter(|event| event["settled"] == true && event["category"] == "violation")
            .map(|event| event["position"].as_u64().unwrap())
            .collect::<Vec<_>>();
        (summary, positions)
    };
    let (finite, positions) = run(
        "finite.json",
        json!({"kind":"finite"}),
        None,
        &records(&[1, 3, 4, 10, 5]),
    );
    assert_eq!(positions, embedded);
    assert_eq!(finite["refused"], 1, "{finite}");
    assert_eq!(finite["clauses"][0]["category"], "violation", "{finite}");
    let first = &finite["clauses"][0]["settlement"];
    assert_eq!(
        finite["clauses"][0]["disposition"]["temporal"]["position"], 0,
        "{finite}"
    );
    assert_eq!(first["position"], "1", "{finite}");
    assert_eq!(first["horizon"], "1", "{finite}");

    let progressed = json!({"kind":"progressed","lower_boundary":"authoritative-origin",
        "binding":{"profile":PROFILE,"clock":"events","parameters":clock}});
    let progress = |through, scope| {
        json!({"progress":{
            "watermark":through, "completeness":{"complete":{"through":through}},
            "scope":scope, "execution":scope
        }})
        .to_string()
    };
    let (prefix, positions) = run(
        "prefix.json",
        progressed.clone(),
        None,
        &[
            level(1),
            level(3),
            level(4),
            progress(2, "open"),
            json!({"checkpoint":"saved.json"}).to_string(),
        ],
    );
    assert_eq!(positions, embedded[..2]);
    assert_eq!(prefix["refused"], 0, "{prefix}");
    assert!(folder.path("saved.json").is_file());
    let (suffix, positions) = run(
        "suffix.json",
        progressed.clone(),
        Some("saved.json"),
        &[
            level(10),
            level(5),
            progress(3, "closed"),
            json!({"end":true}).to_string(),
        ],
    );
    assert_eq!(positions, embedded[2..]);
    assert_eq!(suffix["refused"], 1, "{suffix}");
    assert_eq!(suffix["clauses"][0]["category"], "violation", "{suffix}");
    assert_eq!(
        suffix["clauses"][0]["settlement"], prefix["clauses"][0]["settlement"],
        "{suffix}"
    );

    for (scope, expected) in [("open", "pending"), ("closed", "success")] {
        let (summary, positions) = run(
            "all-true.json",
            progressed.clone(),
            None,
            &[level(1), level(2), progress(1, scope)],
        );
        assert!(positions.is_empty());
        assert_eq!(summary["refused"], 0, "{summary}");
        assert_eq!(summary["clauses"][0]["category"], expected, "{summary}");
    }
}

const EVENT_POSITION_MONITOR_CASES: &str = r#"
use generated::{Monitor, Reading, Verdict};

fn main() {
    assert_eq!(generated::CLAUSE, "RecordLimit");
    assert_eq!(generated::PACKAGE_DIGEST, std::env::args().nth(1).unwrap());
    let mut monitor = Monitor::new();
    let mut positions = Vec::new();
    for level in [1, 3, 4, 10, 5] {
        match (level, monitor.observe(&Reading { level })) {
            (1, Verdict::Ok) | (10, Verdict::Refused) => {}
            (_, Verdict::Breach { position }) if level != 1 && level != 10 => positions.push(position),
            (_, other) => panic!("unexpected verdict for {level}: {other:?}"),
        }
    }
    println!("{positions:?}");
}
"#;
