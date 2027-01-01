// SPDX-License-Identifier: AGPL-3.0-or-later
//! CLI input, cancellation and output for temporal monitoring.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;

use filament_driver::LimitOverrides;
use filament_exact::Cancel;
use filament_semantic_value::catalog::Category;
use fsl_command::command::{self, RunLimits};
use fsl_replay_base::outcome::label::Operation;
use ix_cli_kit::streams;
use ix_trace_rs::implements;

use super::commands::{load_provider_config, with_started_providers, write_command_route};
use super::{
    apply_command_limits, base_command_limits, command_setting_names, entry_usage, limit_operands,
    limit_usage_message, CommandOutput, CommandResult, OutputFormat, Verb,
};
use crate::options::{self, Scanned};
use crate::provider_config::{OptionRefusal, ProviderArguments};

const CANCELLATION_POLL: Duration = Duration::from_millis(20);

/// The operands of `fsl monitor` (FR-025): one `native-monitor/1` request file
/// and the record stream's source, `--input <file>` or standard input.
pub(super) struct MonitorOptions {
    path: PathBuf,
    input: Option<PathBuf>,
    alerts: Option<PathBuf>,
    observe_routes: bool,
    /// Each `--limit name=value` (FR-003).
    limits: LimitOverrides,
    /// `--provider-config` and `--provider-limit`, as every provider-routing
    /// verb takes them (FSL FR-287, FR-644).
    providers: ProviderArguments,
}

impl MonitorOptions {
    pub(super) fn from_scanned(scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let input = scanned.value(options::INPUT).map(PathBuf::from);
        let alerts = scanned.value(options::ALERTS).map(PathBuf::from);
        let mut providers = ProviderArguments::default();
        providers.take_all(scanned)?;
        let limit_operands = limit_operands(scanned)?;
        let limits = LimitOverrides::parse(&limit_operands).map_err(|error| {
            limit_usage_message(
                &error,
                "monitor",
                &command_setting_names(&base_command_limits(Verb::Monitor)),
            )
        })?;
        let [path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(Verb::Monitor).into());
        };
        Ok(Self {
            path: PathBuf::from(path),
            input,
            alerts,
            observe_routes: scanned.has(options::OBSERVE_ROUTES),
            limits,
            providers,
        })
    }
}

/// Wait for an alert to be flushed without trapping the monitor in a FIFO write
/// when the stream is cancelled.
struct AlertWriter {
    pending: SyncSender<Vec<u8>>,
    completed: Receiver<io::Result<()>>,
    cancel: Cancel,
}

impl AlertWriter {
    fn start(mut file: File, cancel: Cancel) -> io::Result<Self> {
        let (pending, lines) = mpsc::sync_channel::<Vec<u8>>(1);
        let (finished, completed) = mpsc::sync_channel(1);
        let _worker = std::thread::Builder::new()
            .name("fsl-monitor-alerts".to_owned())
            .spawn(move || {
                while let Ok(line) = lines.recv() {
                    let written = file.write_all(&line).and_then(|()| file.flush());
                    if finished.send(written).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            pending,
            completed,
            cancel,
        })
    }

    fn write(&self, line: Vec<u8>) -> io::Result<()> {
        if self.cancel.cause().is_some() {
            return Ok(());
        }
        let stopped = || io::Error::other("alert writer stopped");
        self.pending.send(line).map_err(|_| stopped())?;
        loop {
            match self.completed.recv_timeout(CANCELLATION_POLL) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) if self.cancel.cause().is_some() => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(stopped()),
            }
        }
    }
}

/// Writes each encoded line to stdout and, for settled alerts, to the alert
/// sink. Each sink keeps its own write status.
struct MonitorOutput {
    format: OutputFormat,
    closed: bool,
    failure: Option<io::Error>,
    alerts: Option<AlertWriter>,
    alert_failure: Option<io::Error>,
}

impl MonitorOutput {
    #[implements("FR-025-AC-11", "FR-025-AC-12")]
    fn event(&mut self, event: &serde_json::Value) {
        let alert = event["settled"].as_bool() == Some(true)
            && matches!(event["category"].as_str(), Some("violation" | "incomplete"));
        self.line(event, alert, || monitor_event_text(event));
    }

    fn line(&mut self, value: &serde_json::Value, alert: bool, text: impl FnOnce() -> String) {
        let stdout = !self.closed && self.failure.is_none();
        let alert = if alert { self.alerts.as_ref() } else { None };
        if self.alert_failure.is_some() || (!stdout && alert.is_none()) {
            return;
        }
        let mut line = if self.format == OutputFormat::Json {
            match ix_cli_kit::json::encode_canonical(value, false) {
                Ok(encoded) => encoded,
                Err(error) => {
                    self.failure = Some(io::Error::other(error.to_string()));
                    return;
                }
            }
        } else {
            text()
        };
        line.push('\n');
        if stdout {
            match streams::write_primary_stdout(line.as_bytes()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => self.closed = true,
                Err(error) => self.failure = Some(error),
            }
        }
        if let Some(output) = alert {
            if let Err(error) = output.write(line.into_bytes()) {
                self.alert_failure = Some(error);
            }
        }
    }
}

fn monitor_status(settled: &serde_json::Value) -> &'static str {
    if settled == &serde_json::Value::Bool(true) {
        "settled"
    } else {
        "pending"
    }
}

#[implements("FR-025-AC-8", "FR-002-AC-42")]
pub(super) fn monitor_event_text(event: &serde_json::Value) -> String {
    let mut line = format!(
        "{} {} {} {}",
        event["record"],
        event["clause"].as_str().unwrap_or("-"),
        event["category"].as_str().unwrap_or("-"),
        monitor_status(&event["settled"]),
    );
    append_checking(&mut line, event);
    line
}

#[implements("FR-025-AC-8", "FR-002-AC-42")]
pub(super) fn monitor_summary_text(summary: &serde_json::Value) -> String {
    let mut lines: Vec<String> = summary["clauses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|clause| {
            let mut line = format!(
                "{} {} {}",
                clause["clause"].as_str().unwrap_or("-"),
                clause["category"].as_str().unwrap_or("-"),
                monitor_status(&clause["settled"]),
            );
            append_checking(&mut line, clause);
            line
        })
        .collect();
    let mut totals = format!(
        "records {} refused {}",
        summary["records"], summary["refused"]
    );
    append_checking(&mut totals, summary);
    lines.push(totals);
    if let (Some(checked), Some(violations), Some(gaps)) = (
        summary["checked"].as_u64(),
        summary["violations"].as_u64(),
        summary["gaps"].as_u64(),
    ) {
        lines.push(format!(
            "checked {checked} violations {violations} gaps {gaps}"
        ));
    }
    for item in summary["items"].as_array().into_iter().flatten() {
        let mut line = format!(
            "item {}: {} {}",
            item["request_index"],
            item["claim_name"].as_str().unwrap_or("-"),
            item["record"]["result"]
                .as_str()
                .unwrap_or_else(|| { item["category"].as_str().unwrap_or("-") }),
        );
        append_checking(&mut line, item);
        lines.push(line);
    }
    lines.join("\n")
}

fn append_checking(line: &mut String, item: &serde_json::Value) {
    if let Some(checking) = item["checking"].as_str() {
        line.push_str(" checking=");
        line.push_str(checking);
    }
}

/// The monitor's record stream, read on its own thread so a cancelled run
/// ends the stream without waiting for a blocked read (FR-025).
struct CancellableRecords {
    read_next: std::sync::mpsc::Sender<()>,
    records: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    cancel: Cancel,
}

impl CancellableRecords {
    /// How often a waiting read looks at the cancellation handle.
    fn new(reader: Box<dyn io::BufRead + Send>, cancel: Cancel) -> Self {
        let (read_next, requests) = std::sync::mpsc::channel();
        let (sender, records) = std::sync::mpsc::sync_channel(1);
        // A request starts exactly one record read. The run can publish and
        // flush its events before requesting another record.
        let _ = std::thread::Builder::new()
            .name("fsl-monitor-records".to_owned())
            .spawn(move || {
                let mut lines = io::BufRead::split(reader, b'\n');
                while requests.recv().is_ok() {
                    let Some(record) = lines.next() else {
                        break;
                    };
                    if sender.send(record).is_err() {
                        break;
                    }
                }
            });
        Self {
            read_next,
            records,
            cancel,
        }
    }

    #[implements("FR-025-AC-9")]
    fn next_with(
        &self,
        mut receive: impl FnMut() -> Result<io::Result<Vec<u8>>, std::sync::mpsc::RecvTimeoutError>,
    ) -> Option<io::Result<Vec<u8>>> {
        loop {
            if self.cancel.cause().is_some() {
                return None;
            }
            match receive() {
                Ok(record) if self.cancel.cause().is_none() => return Some(record),
                Ok(_) => return None,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Iterator for CancellableRecords {
    type Item = io::Result<Vec<u8>>;

    #[implements("FR-025-AC-9")]
    fn next(&mut self) -> Option<Self::Item> {
        if self.cancel.cause().is_some() || self.read_next.send(()).is_err() {
            return None;
        }
        self.next_with(|| self.records.recv_timeout(CANCELLATION_POLL))
    }
}

/// Run the `native-monitor/1` request over its record stream, writing each
/// event to standard output before the next record is read, then the summary.
/// The exit code is FSL's. A refusal before any record is read is the
/// command-error envelope.
#[implements("FR-025-AC-1", "FR-025-AC-2", "FR-025-AC-9")]
pub(super) fn run(options: &MonitorOptions, format: OutputFormat) -> CommandResult {
    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Monitor)) {
        Ok(limits) => limits,
        Err(message) => return CommandResult::input_refusal(Operation::Monitor, message),
    };
    let config = match load_provider_config(&options.providers, Operation::Monitor) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let alerts = match &options.alerts {
        Some(path) => match OpenOptions::new().create(true).append(true).open(path) {
            Ok(file) => Some(file),
            Err(error) => {
                return CommandResult::input_refusal(
                    Operation::Monitor,
                    format!("could not open --alerts `{}`: {error}", path.display()),
                );
            }
        },
        None => None,
    };
    let reader: Box<dyn io::BufRead + Send> = match &options.input {
        Some(path) => match File::open(path) {
            Ok(file) => Box::new(io::BufReader::new(file)),
            Err(error) => {
                return CommandResult::input_refusal(
                    Operation::Monitor,
                    format!("could not open --input `{}`: {error}", path.display()),
                );
            }
        },
        None => Box::new(io::BufReader::new(io::stdin())),
    };
    let path = options.path.clone();
    // The run is one signal-reporting session: SIGINT or SIGTERM cancels the
    // handle with cause `requested`, the record stream ends at once even
    // while a read blocks, and FSL retains the cancelled prefix's summary and exit.
    // The configured providers start inside it and FSL routes the request's
    // `items` to them before the first record (FSL FR-644, FR-635).
    let ran = with_started_providers(
        config,
        &options.providers,
        true,
        move |negotiation, engines, provider_options, cancel, _signals| {
            let alerts = alerts
                .map(|file| AlertWriter::start(file, cancel.clone()))
                .transpose()?;
            let mut output = MonitorOutput {
                format,
                closed: false,
                failure: None,
                alerts,
                alert_failure: None,
            };
            let records = CancellableRecords::new(reader, cancel.clone());
            let summary = command::monitor(
                &path,
                records,
                &mut |event| {
                    output.event(event.as_value());
                    if output.alert_failure.is_some() {
                        cancel.cancel(filament_exact::CancelCause::Requested);
                    }
                },
                command::MonitorProviders {
                    negotiate: negotiation,
                    providers: engines,
                    options: provider_options,
                },
                RunLimits::default(),
                &caller,
                cancel,
            );
            Ok::<_, io::Error>((summary, output))
        },
    );
    let (summary, mut output) = match ran {
        Ok(Ok(Ok(ran))) => ran,
        Ok(Ok(Err(error))) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not start --alerts writer: {error}"),
            );
        }
        Ok(Err(failure)) => return failure.into_result(Operation::Monitor),
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    if let Some(error) = output.alert_failure {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("could not write --alerts: {error}"),
        );
    }
    let summary = match summary {
        Ok(summary) => summary,
        Err(error) => {
            return CommandResult::document(error.outcome_document());
        }
    };
    output.line(summary.as_value(), false, || {
        monitor_summary_text(summary.as_value())
    });
    if let Some(error) = output.failure {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("could not write the monitor stream: {error}"),
        );
    }
    if options.observe_routes {
        write_command_route("monitor", summary.route_evidence());
    }
    let Some(category) = Category::ALL
        .into_iter()
        .find(|category| category.exit_code() == summary.exit_code)
    else {
        return CommandResult::failure(
            Category::InternalFailure,
            format!(
                "the monitor exit code {} names no category",
                summary.exit_code
            ),
        );
    };
    CommandResult {
        category,
        document: None,
        document_bytes: None,
        diagnostic: None,
        diagnostic_on_stderr: false,
        output: CommandOutput::Primary,
        text_output: None,
        analyze_document: None,
        render_sources: None,
        streamed: true,
        publication_deadline: None,
    }
}

#[cfg(test)]
mod tests {
    use super::CancellableRecords;
    use ix_trace_rs::trace;
    #[test]
    #[trace("FR-025-AC-9")]
    fn cancellation_during_receive_preserves_the_original_monitor_prefix() {
        use std::io;

        use filament_exact::{Cancel, CancelCause};
        use fsl_command::command::{self, CommandLimits, MonitorPreparationLimits, RunLimits};
        use serde_json::json;

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
        directory.path().join("unit.native"),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile i = \"filament.temporal.infinite-trace/v1\";\n\
         record Reading { level: Int[0, 9]; }\n\
         temporal Never using i over (r: Reading) clock \"steps\" on origin { always holds(r.level < 2) }\n",
    ).unwrap();
        let path = directory.path().join("monitor.json");
        std::fs::write(
        &path,
        json!({"format":"native-monitor/1", "request":{
            "models":[], "program":{"source":{"file":"unit.native", "authority":"agent-ix",
            "identity":"test:monitor-receive", "document":"MonitorReceive", "formal_revision":1}},
            "clauses":[{"name":"Never"}], "trace":{"kind":"finite"}
        }})
        .to_string(),
    )
    .unwrap();
        for post_cancel in [
            Ok(b"not json".to_vec()),
            Err(io::Error::other("post-cancellation input failure")),
        ] {
            let cancel = Cancel::new();
            let (_sender, receiver) = std::sync::mpsc::channel();
            let (read_next, _requests) = std::sync::mpsc::channel();
            let records = CancellableRecords {
                read_next,
                records: receiver,
                cancel: cancel.clone(),
            };
            let mut post_cancel = Some(post_cancel);
            let mut receives = 0;
            let input = std::iter::from_fn(|| {
                records.next_with(|| {
                    receives += 1;
                    if receives == 1 {
                        return Ok(Ok(
                            json!({"observation":{"sample":{"level":{"integer":"0"}}}})
                                .to_string()
                                .into_bytes(),
                        ));
                    }
                    assert_eq!(
                        cancel.cause(),
                        None,
                        "the receive began before cancellation"
                    );
                    cancel.cancel(CancelCause::Requested);
                    Ok(post_cancel
                        .take()
                        .expect("one result arrives after cancellation"))
                })
            });
            let mut negotiation = filament_driver::AnalyzeNegotiation::fsl().unwrap();
            let mut events = Vec::new();
            let summary = command::monitor(
                &path,
                input,
                &mut |event| events.push(event.as_value().clone()),
                command::MonitorProviders {
                    negotiate: &mut negotiation,
                    providers: filament_driver::run_engines(Vec::new()).unwrap(),
                    options: &fsl_analyze::provider::ProviderOptions::default(),
                },
                RunLimits::default(),
                &CommandLimits::monitor(MonitorPreparationLimits {
                    work: u64::MAX,
                    storage: 268_435_456,
                }),
                &cancel,
            )
            .expect("cancellation retains the original prefix summary");
            assert_eq!(
                receives, 2,
                "cancellation happened inside the second receive"
            );
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["record"], 0);
            assert_eq!(summary.exit_code, 22);
            let summary = summary.as_value();
            assert_eq!(summary["format"], "filament.monitor-summary/1");
            assert_eq!(summary["cancelled"], "requested");
            assert_eq!(summary["records"], 1);
            assert_eq!(summary["refused"], 0);
        }
    }
}
