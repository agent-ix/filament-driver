// SPDX-License-Identifier: AGPL-3.0-or-later

use super::{
    options, parse_invocation, read_source, relabel_header, CheckOptions, ExecutionEngine,
    ExportOptions, Invocation, LimitOverrides, OptionRefusal, OutputFormat, RunOptions, Scan,
    SpineLimits, Verb,
};
use fsl_foundation::Setting;
use ix_trace_rs::trace;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
        let records = super::CancellableRecords {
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

#[test]
#[trace("FR-002-AC-31", "FSL-FR-255-AC-59")]
fn run_settings_union_preserves_route_names_and_jit_only_preparation() {
    let interpreter = super::run_setting_names(ExecutionEngine::Interpreter);
    let jit = super::run_setting_names(ExecutionEngine::Jit);
    for names in [&interpreter, &jit] {
        let unique: std::collections::BTreeSet<_> = names.iter().copied().collect();
        assert_eq!(names.len(), unique.len(), "each setting is listed once");
        for name in [
            "export_evidence.max_wall_time",
            "export_evidence.max_memory",
            "export_evidence.max_output",
            "export_evidence.max_artifact",
            "s1.nodes",
            "admission.population_members",
            "observation.input_bytes",
            "monitor.max_window_values",
            "replay.input_bytes",
        ] {
            assert!(names.contains(&name), "missing {name}: {names:?}");
        }
    }
    assert_eq!(super::run_setting_names(ExecutionEngine::Aot), interpreter,);
    for setting in [Setting::PrepareCompileSteps, Setting::PrepareCodeBytes] {
        assert!(!interpreter.contains(&setting.name()));
        assert!(jit.contains(&setting.name()));
    }
    assert!(interpreter.iter().all(|name| jit.contains(name)));
    assert_eq!(jit.len(), interpreter.len() + 2);
    for setting in fsl_command::command::accepted_settings(fsl_command::command::RunRoute::Call) {
        assert!(
            jit.contains(&setting.name()),
            "source-call setting {setting:?}"
        );
    }
    for setting in [
        Setting::ExportEvidenceMaxWallTime,
        Setting::ExportEvidenceMaxMemory,
        Setting::ExportEvidenceMaxOutput,
        Setting::ExportEvidenceMaxArtifact,
    ] {
        let options = parse_run(&[
            OsString::from("evidence.json"),
            OsString::from("--limit"),
            OsString::from(format!("{}=17", setting.name())),
        ])
        .expect("a run accepts an evidence setting");
        let limits = super::request_override_maps(&options.limits);
        assert_eq!(limits, std::collections::BTreeMap::from([(setting, 17)]));
    }
}

#[test]
#[trace("FR-026-AC-2")]
fn retained_replay_inherits_the_shorter_request_deadline() {
    assert_eq!(super::commands::replay_deadline_ms(5_000, Some(800)), 800);
    assert_eq!(super::commands::replay_deadline_ms(800, Some(5_000)), 800);
    assert_eq!(super::commands::replay_deadline_ms(800, None), 800);
}

#[test]
#[trace("FR-026-AC-7")]
fn retained_replay_request_deadline_stops_before_publication() {
    use filament_exact::{Cancel, CancelCause};

    let cancel = Cancel::new();
    let inherited =
        crate::signals::DeadlineGuard::new(cancel.clone(), std::time::Duration::from_secs(5))
            .unwrap();
    let shorter = super::commands::shorter_replay_deadline(&inherited, 0, 5_000)
        .expect("request deadline is representable");
    assert_eq!(
        super::commands::poll_replay_deadline(shorter.as_ref(), &inherited),
        Some(CancelCause::Deadline),
        "the final pre-publication poll observes the shorter request deadline"
    );
}

#[test]
#[trace("FR-026-AC-7")]
fn retained_replay_final_poll_keeps_an_inherited_cancellation() {
    use filament_exact::{Cancel, CancelCause};

    let cancel = Cancel::new();
    let inherited =
        crate::signals::DeadlineGuard::new(cancel.clone(), std::time::Duration::from_secs(5))
            .unwrap();
    cancel.cancel(CancelCause::Requested);
    assert_eq!(
        super::commands::poll_replay_deadline(None, &inherited),
        Some(CancelCause::Requested),
        "the final pre-publication poll preserves the request cancellation"
    );
}

#[test]
#[trace("FR-026-AC-7")]
fn retained_replay_cancellation_is_checked_after_result_serialization() {
    let cancel = super::Cancel::new();
    let signals = crate::signals::SignalContext::default();
    let session = signals.activate_reporting(cancel.clone());
    let guard =
        crate::signals::DeadlineGuard::new(cancel, std::time::Duration::from_secs(5)).unwrap();
    let mut result = super::CommandResult::document(super::OutcomeDocument::new(
        super::Operation::Replay,
        None,
        super::Category::Success,
    ));
    result.publication_deadline = Some(super::PublicationDeadline {
        guard,
        path: PathBuf::from("request.json"),
        _session: session,
    });
    let mut published = Vec::new();
    let category = super::emit_result_with_hook(
        &result,
        OutputFormat::Json,
        |bytes| {
            published.extend_from_slice(bytes);
            Ok(())
        },
        || signals.request_active_for_test(),
    );
    assert_eq!(category, super::Category::Incomplete);
    let document: serde_json::Value =
        serde_json::from_slice(&published).expect("typed refusal is published as JSON");
    assert_eq!(document["category"], "incomplete");
    assert_eq!(document["diagnostics"][0]["cause"], "requested");
}

#[test]
#[trace("FR-026-AC-7")]
fn retained_replay_deadline_is_checked_after_result_serialization() {
    let cancel = super::Cancel::new();
    let guard =
        crate::signals::DeadlineGuard::new(cancel.clone(), std::time::Duration::ZERO).unwrap();
    let mut result = super::CommandResult::document(super::OutcomeDocument::new(
        super::Operation::Replay,
        None,
        super::Category::Success,
    ));
    result.publication_deadline = Some(super::PublicationDeadline {
        guard,
        path: PathBuf::from("request.json"),
        _session: crate::signals::SignalContext::default().activate_reporting(cancel),
    });
    let mut published = Vec::new();
    let category = super::emit_result_with(&result, OutputFormat::Json, |bytes| {
        published.extend_from_slice(bytes);
        Ok(())
    });
    assert_eq!(category, super::Category::Incomplete);
    let document: serde_json::Value =
        serde_json::from_slice(&published).expect("typed refusal is published as JSON");
    assert_eq!(document["category"], "incomplete");
    assert_eq!(document["diagnostics"][0]["cause"], "deadline");
}

#[test]
#[trace("FR-026-AC-6", "FR-026-AC-7")]
fn bounded_frame_stop_keeps_fsl_replay_step_diagnostic() {
    let error = crate::frame_replay::IntakeError::BoundedStop(filament_exact::Stop::Cancelled {
        cause: filament_exact::CancelCause::Deadline,
    });
    assert!(error.to_string().contains("Cancelled"));
    let refusal =
        super::commands::frame_intake_refusal(error, Path::new("request.json"), OutputFormat::Json);
    let document = refusal.document.expect("typed stop becomes FSL document");
    assert_eq!(document.category(), super::Category::Incomplete);
    assert_eq!(document.last_stage(), Some(fsl_replay::OutcomeStage::S8));
    assert_eq!(document.diagnostics()[0].cause(), Some("deadline"));
}

/// A stop during frame preparation keeps FSL's typed category instead of
/// becoming an invalid request.
#[test]
#[trace("FR-026-AC-6", "FR-026-AC-7")]
fn frame_preparation_stops_are_incomplete_not_invalid_requests() {
    use filament_driver::RetainedFrameReplayError;
    use filament_exact::{CancelCause, Stop};
    use fsl_foundation::stop_record::StopRecord;
    use fsl_replay::FrameReplayPreparationRefusal;

    let preparation = |record| {
        RetainedFrameReplayError::Preparation(Box::new(FrameReplayPreparationRefusal::Stopped(
            Box::new(record),
        )))
    };
    for (error, cause) in [
        (
            preparation(StopRecord::interruption(CancelCause::Deadline)),
            Some("deadline"),
        ),
        (
            preparation(StopRecord::interruption(CancelCause::Requested)),
            Some("requested"),
        ),
        (
            preparation(StopRecord::search_limit("expansion.max_candidates", 4, 9)),
            None,
        ),
        (
            RetainedFrameReplayError::Envelope(fsl_replay_base::witness::WitnessRefusal::Stopped(
                Stop::Cancelled {
                    cause: CancelCause::Deadline,
                },
            )),
            Some("deadline"),
        ),
    ] {
        let refusal = super::commands::frame_codegen_refusal(
            error,
            Path::new("request.json"),
            OutputFormat::Json,
        );
        let document = refusal.document.expect("typed stop becomes FSL document");
        assert_eq!(document.category(), super::Category::Incomplete);
        assert_eq!(document.last_stage(), Some(fsl_replay::OutcomeStage::S8));
        if cause.is_some() {
            assert_eq!(document.diagnostics()[0].cause(), cause);
        }
    }
}

#[test]
#[trace("FR-026-AC-6", "FR-026-AC-7")]
fn bounded_frame_leaf_stop_keeps_typed_fsl_replay_diagnostic() {
    let error = crate::frame_replay::IntakeError::Leaf(
        fsl_command::replay_request::ReplayLeafReadError::Stopped {
            pointer: "/request/value".to_owned(),
            stop: filament_exact::Stop::Cancelled {
                cause: filament_exact::CancelCause::Requested,
            },
        },
    );
    let refusal =
        super::commands::frame_intake_refusal(error, Path::new("request.json"), OutputFormat::Json);
    let document = refusal
        .document
        .expect("typed leaf stop becomes FSL document");
    assert_eq!(document.category(), super::Category::Incomplete);
    assert_eq!(document.last_stage(), Some(fsl_replay::OutcomeStage::S8));
    assert_eq!(document.diagnostics()[0].cause(), Some("requested"));
}

#[test]
#[trace("FR-022-AC-14", "FR-022-AC-15", "FR-006-AC-19")]
fn configured_unbounded_temporal_process_exit_reaches_the_qualification_host() {
    use fsl_qualification::qualify::NativeAnalysis;

    let directory = tempfile::tempdir().expect("qualification input directory");
    let request_log = directory.path().join("provider-request.json");
    for (file, bytes) in [
        (
            "analyze-counter.fsl",
            include_bytes!("../../tests/fixtures/analyze-counter.fsl").as_slice(),
        ),
        (
            "analyze-counter.semantic-ir.json",
            include_bytes!("../../tests/fixtures/analyze-counter.semantic-ir.json").as_slice(),
        ),
        (
            "analyze-counter-start.json",
            include_bytes!("../../tests/fixtures/analyze-counter-start.json").as_slice(),
        ),
    ] {
        std::fs::write(directory.path().join(file), bytes).expect("literal model-subject input");
    }
    let mut request: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/analyze-counter.json"))
            .expect("the existing public model-subject request");
    request["request"]["items"] = serde_json::json!([
        {"claim":"Bounded","backend":"qualification.temporal-exit"}
    ]);
    let request_path = directory.path().join("analyze.json");
    std::fs::write(
        &request_path,
        serde_json::to_vec(&request).expect("analysis request bytes"),
    )
    .expect("analysis request");
    let options = fsl_analyze::provider::ProviderOptions::default();
    let cancel = super::Cancel::new();
    let mut providers = temporal_exit_provider(&request_log, &options, &cancel);
    let negotiation = filament_driver::AnalyzeNegotiation::with_providers(&providers.descriptors)
        .expect("the actual admitted backend participates in negotiation");
    let host = filament_driver::qualification::DriverAnalysis::with_providers(
        negotiation,
        std::mem::take(&mut providers.engines),
        options,
    );
    let result = host.analyze(
        &request_path,
        fsl_command::command::RunLimits::default(),
        &fsl_command::command::CommandLimits::analyze(),
        &cancel,
    );
    drop(host);
    providers.close();
    let result = result.expect("the public request is admitted before the provider exits");
    let outcome = result.value.as_value().clone();
    let received: serde_json::Value =
        serde_json::from_slice(&std::fs::read(request_log).unwrap_or_else(|error| {
            panic!("the selected process never received its temporal request: {error}; {outcome}")
        }))
        .expect("received request JSON");
    assert_eq!(received["contract_version"], "filament.backend-provider/v1");
    assert_eq!(
        received["request"]["items"][0]["kind"],
        "temporal-satisfaction"
    );
    assert_eq!(
        received["request"]["items"][0]["extent"]["classification"],
        "unbounded"
    );
    assert_eq!(outcome["category"], "internal-failure", "{outcome}");
    assert_eq!(outcome["last_stage"], serde_json::Value::Null, "{outcome}");
    assert_eq!(
        outcome["items"][0]["record"],
        serde_json::json!({
            "result":"failed","backend":"qualification.temporal-exit",
            "settled_by":"result","cause":{"kind":"tool-failure","defect":"nonzero-exit"}
        }),
        "{outcome}"
    );
    assert_eq!(
        outcome["aggregate"],
        serde_json::json!({"status":"incomplete","gaps":[
            {"request_index":0,"reason":"not-proved","result":"failed"}
        ]}),
        "{outcome}"
    );
    assert_eq!(
        outcome["items"][0]["accounting"],
        serde_json::json!({"request_index":0,"settled_by":"result"}),
        "the exited process supplied no producer method, limits or tool record: {outcome}"
    );
    assert_eq!(
        outcome["items"][0]["axes"],
        serde_json::json!({"activation":"unavailable","execution":null,
                "truth":null,"settlement":"unavailable"}),
        "{outcome}"
    );
}

fn temporal_exit_provider(
    request_log: &Path,
    options: &fsl_analyze::provider::ProviderOptions,
    cancel: &super::Cancel,
) -> super::StartedProviders {
    super::start_providers(
        crate::provider_config::ProviderConfig {
            format: crate::provider_config::FORMAT.to_owned(),
            providers: vec![crate::provider_config::ProviderEntry {
                path: crate::process_provider::fixture_executable(),
                arguments: vec![
                    "temporal-exit".to_owned(),
                    request_log.display().to_string(),
                ],
            }],
        },
        &options.provider_limits,
        false,
        &crate::signals::SignalContext::default(),
        cancel,
    )
    .unwrap_or_else(|error| match error {
        super::ProviderStartFailure::Host { name, error } => {
            panic!("the production startup refused the temporal manifest from {name}: {error:?}")
        }
        super::ProviderStartFailure::Registration(message) => {
            panic!("the production startup refused the temporal manifest: {message}")
        }
        super::ProviderStartFailure::UnsupportedPlatform { limit, platform } => {
            panic!("provider limit {limit} is unsupported on {platform}")
        }
    })
}

#[test]
#[trace("FR-006-AC-25", "FR-022-AC-15")]
fn configured_unbounded_temporal_manifest_is_registered_without_dispatch() {
    let directory = tempfile::tempdir().expect("provider input directory");
    let request_log = directory.path().join("request.json");
    let providers = temporal_exit_provider(
        &request_log,
        &fsl_analyze::provider::ProviderOptions::default(),
        &super::Cancel::new(),
    );
    assert_eq!(providers.descriptors.len(), 1);
    assert_eq!(
        providers.descriptors[0].id().as_str(),
        "qualification.temporal-exit"
    );
    assert_eq!(
        providers.descriptors[0].origin(),
        fsl_route::ProviderOrigin::Process
    );
    assert!(!request_log.exists(), "registration never starts analysis");
    providers.close();
}

fn scanned(verb: &str, arguments: &[OsString]) -> Result<crate::options::Scanned, String> {
    let entry = crate::options::entry(verb).expect("verb has an option table entry");
    match crate::options::scan(entry, arguments).map_err(|refusal| refusal.message().to_owned())? {
        crate::options::Scan::Options(scanned) => Ok(scanned),
        crate::options::Scan::Help => Err("help requested".to_owned()),
    }
}

fn parse_export(arguments: &[OsString]) -> Result<ExportOptions, super::UsageError> {
    ExportOptions::from_scanned(&scanned("export", arguments)?)
}

fn parse_check(arguments: &[OsString]) -> Result<CheckOptions, OptionRefusal> {
    let scanned = scanned("check", arguments)?;
    CheckOptions::from_scanned(&scanned)
}

pub(super) fn parse_run(arguments: &[OsString]) -> Result<RunOptions, OptionRefusal> {
    let scanned = scanned("run", arguments)?;
    RunOptions::from_scanned(&scanned)
}

/// Trace: FR-002-AC-13; only the renderer's own header is relabelled.
#[test]
fn relabel_header_replaces_only_the_operation_header() {
    assert_eq!(
        relabel_header("execute: success (exit 0) at S6a\n", "execute", "run"),
        "run: success (exit 0) at S6a\n"
    );
    // Text without the header keeps a diagnostic line's own `: `.
    let bare = "<no-source>: io-error: cannot access x\n";
    assert_eq!(relabel_header(bare, "execute", "run"), bare);
    assert_eq!(
        relabel_header("executed: x\n", "execute", "run"),
        "executed: x\n"
    );
}

#[test]
fn unavailable_limit_error_is_generic_and_cli_message_names_operation() {
    let error = filament_driver::LimitError::OperationUnavailable {
        setting: Setting::ExploreStates,
        operation: "run",
    };
    assert_eq!(
        error.to_string(),
        "limit setting `explore.states` is unavailable for the `run` operation"
    );
    assert_eq!(
        error.message_for("run"),
        "limit setting `explore.states` is unavailable for the `run` operation"
    );
}

/// Trace: FR-002-AC-1, root command surface.
#[test]
fn root_parser_recognizes_every_lifecycle_verb() {
    for verb in [
        "parse", "format", "check", "compile", "run", "analyze", "monitor", "prove", "replay",
        "generate", "inspect",
    ] {
        let args = vec![OsString::from(verb)];
        assert!(
            matches!(parse_invocation(&args), Ok(Invocation::Operation { .. })),
            "{verb}"
        );
    }
}

#[test]
fn export_options_accept_output_and_one_request_file() {
    let parsed = parse_export(&[
        OsString::from("--output"),
        OsString::from("model.tla"),
        OsString::from("request.json"),
    ])
    .expect("valid export arguments");
    assert_eq!(parsed.output.as_deref(), Some(Path::new("model.tla")));
    assert_eq!(parsed.request, Path::new("request.json"));
    assert!(parsed.limits.values().is_empty());
    let request_only = parse_export(&[OsString::from("request.json")])
        .expect("the request may name its own output");
    assert_eq!(request_only.output, None);
    assert!(parse_export(&[
        OsString::from("--output"),
        OsString::from("model.tla"),
        OsString::from("--output"),
        OsString::from("other.tla"),
        OsString::from("request.json"),
    ])
    .is_err());
}

#[test]
fn export_options_accept_repeated_export_and_compile_limits() {
    let parsed = parse_export(&[
        OsString::from("--output"),
        OsString::from("model.tla"),
        OsString::from("request.json"),
        OsString::from("--limit"),
        OsString::from("export.output_bytes=4096"),
        OsString::from("--limit"),
        OsString::from("export.nodes=20"),
        OsString::from("--limit"),
        OsString::from("s1.input_bytes=1024"),
    ])
    .expect("valid export limits");
    let mut limits = SpineLimits::default();
    parsed
        .limits
        .apply_to_export(&mut limits)
        .expect("supported export and compile limits");
    assert_eq!(limits.export.output_bytes, Some(4096));
    assert_eq!(limits.export.nodes, Some(20));
    assert_eq!(limits.source.source_bytes, 1024);
    assert!(parse_export(&[
        OsString::from("--output"),
        OsString::from("model.tla"),
        OsString::from("request.json"),
        OsString::from("--limit"),
        OsString::from("export.output_bytes=-1"),
    ])
    .is_err());
    assert!(parse_export(&[
        OsString::from("request.json"),
        OsString::from("--limit"),
        OsString::from("unknown.limit=5"),
    ])
    .is_err());
}

#[test]
fn export_options_route_evidence_and_reject_conflicting_inputs() {
    let evidence = parse_export(&[
        OsString::from("--evidence"),
        OsString::from("evidence.json"),
    ])
    .expect("evidence request");
    assert_eq!(evidence.request, Path::new("evidence.json"));
    assert_eq!(evidence.selection, super::ExportSelection::Evidence);
    assert_eq!(
        parse_export(&[OsString::from("request.json")])
            .unwrap()
            .selection,
        super::ExportSelection::Ordinary
    );
    assert!(parse_export(&[
        OsString::from("--evidence"),
        OsString::from("evidence.json"),
        OsString::from("--output"),
        OsString::from("model.tla"),
    ])
    .is_err());
    assert!(parse_export(&[
        OsString::from("request.json"),
        OsString::from("--evidence"),
        OsString::from("evidence.json"),
    ])
    .is_err());
}

#[test]
fn export_without_an_export_member_is_invalid_input() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let request = directory.path().join("request.json");
    std::fs::write(
            &request,
            r#"{"format":"native-run/1","request":{"models":[],"program":{"source":{"file":"ir608-run.fsl","authority":"issuer","identity":"document","document":"CliFrontend","formal_revision":1}}}}"#,
        )
        .expect("write the request");
    let output = directory.path().join("model.tla");
    let result = super::export(
        &ExportOptions {
            output: Some(output.clone()),
            request,
            selection: super::ExportSelection::Ordinary,
            limits: LimitOverrides::default(),
        },
        OutputFormat::Json,
    );
    assert_eq!(result.category, super::Category::Refusal);
    let document: serde_json::Value = serde_json::from_slice(
        &fsl_command::outcome_format::outcome_document_bytes(
            &result.document.expect("FSL refusal"),
        )
        .expect("FSL refusal bytes"),
    )
    .unwrap();
    assert_eq!(document["diagnostics"][0]["code"], "invalid-request");
    assert!(document["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("missing required member /request/export"));
    assert!(document["last_stage"].is_null());
    assert!(document["result"].is_null());
    assert!(!output.exists());
}

/// `dot` is an unsupported `--format` value on every verb.
#[trace("FR-002-AC-18")]
#[test]
fn dot_is_refused_on_every_verb() {
    for verb in Verb::ALL {
        let args = vec![
            OsString::from(verb.name()),
            OsString::from("--format"),
            OsString::from("dot"),
        ];
        let message = parse_invocation(&args).expect_err(verb.name());
        assert_eq!(
            message.to_string(),
            "unknown output format `dot` (--format accepts text or json)"
        );
    }
}

/// Trace: FR-002-AC-1
#[test]
fn accepts_shared_format_without_resolving_config_or_output() {
    let args = vec![
        OsString::from("check"),
        OsString::from("--format"),
        OsString::from("json"),
    ];
    assert!(matches!(
        parse_invocation(&args),
        Ok(Invocation::Operation {
            format: OutputFormat::Json,
            ..
        })
    ));
}

/// Trace: FR-002, preserve the raw operation arguments for handlers.
#[test]
fn retains_operation_arguments_at_the_dispatch_boundary() {
    let args = vec![
        OsString::from("run"),
        OsString::from("--limit"),
        OsString::from("steps=12"),
        OsString::from("unit.fsl"),
    ];
    assert!(matches!(
        parse_invocation(&args),
        Ok(Invocation::Operation { raw_arguments, .. }) if raw_arguments == args[1..]
    ));
}

/// Trace: QSL-1972 / FR-866-AC-5; check parses its named model and library inputs.
#[test]
fn check_options_accept_model_libraries_and_dependent_byte_limit() {
    let args = vec![
        OsString::from("unit.fsl"),
        OsString::from("--model"),
        OsString::from("example/one=model.json"),
        OsString::from("--model"),
        OsString::from("example/two=other=model.json"),
        OsString::from("--library"),
        OsString::from("test/geometry=geometry.native"),
        OsString::from("--library"),
        OsString::from("test/units=units.native"),
        OsString::from("--dependent-bytes"),
        OsString::from("1234"),
    ];
    let options = parse_check(&args).expect("valid check inputs");
    assert_eq!(options.path, "unit.fsl");
    assert_eq!(
        options.model,
        [
            ("example/one".to_owned(), PathBuf::from("model.json")),
            ("example/two".to_owned(), PathBuf::from("other=model.json")),
        ]
    );
    assert_eq!(
        options.libraries,
        [
            ("test/geometry".to_owned(), PathBuf::from("geometry.native")),
            ("test/units".to_owned(), PathBuf::from("units.native")),
        ]
    );
    assert_eq!(options.dependent_bytes, 1234);
}

/// Trace: QSL-1972 / FR-866-AC-5; malformed named check inputs refuse during argv parsing.
#[test]
fn check_options_reject_missing_or_duplicate_model_and_invalid_byte_limit() {
    for args in [
        vec![OsString::from("unit.fsl"), OsString::from("--model")],
        vec![OsString::from("unit.fsl"), OsString::from("--library")],
        vec![
            OsString::from("unit.fsl"),
            OsString::from("--dependent-bytes"),
            OsString::from("many"),
        ],
        vec![
            OsString::from("unit.fsl"),
            OsString::from("--model"),
            OsString::from("example/one=one.json"),
            OsString::from("--model"),
            OsString::from("example/one=two.json"),
        ],
        vec![
            OsString::from("unit.fsl"),
            OsString::from("--model"),
            OsString::from("one.json"),
        ],
        vec![
            OsString::from("unit.fsl"),
            OsString::from("--model"),
            OsString::from("=one.json"),
        ],
        vec![
            OsString::from("unit.fsl"),
            OsString::from("--model"),
            OsString::from("example/one="),
        ],
    ] {
        assert!(parse_check(&args).is_err(), "accepted {args:?}");
    }
}

/// Trace: FR-002-AC-24; the table refuses a repeat of an option it does not
/// mark repeatable, for flags and valued options, before the verb checks run.
#[test]
fn the_table_refuses_a_repeated_non_repeatable_option() {
    for arguments in [
        vec!["--markdown", "--markdown", "a", "b", "x.md"],
        vec![
            "--integer-division",
            "floor",
            "--integer-division",
            "floor",
            "u.fsl",
        ],
        vec!["--extensions", "s.json", "--extensions", "s.json", "u.fsl"],
        vec!["--dependent-bytes", "1", "--dependent-bytes", "2", "u.fsl"],
    ] {
        let arguments: Vec<OsString> = arguments.into_iter().map(OsString::from).collect();
        let entry = options::entry("check").expect("check entry");
        let refusal = options::scan(entry, &arguments).expect_err("a repeated option");
        assert_eq!(
            matches!(refusal, options::Refusal::Repeated(_)),
            arguments[0] == "--integer-division",
            "{arguments:?}"
        );
        assert!(refusal.message().contains("may be supplied only once"));
    }
    let repeatable = [
        "--model",
        "a=1",
        "--model",
        "b=2",
        "--library",
        "c=3",
        "--library",
        "d=4",
        "--limit",
        "x=1",
        "--limit",
        "y=2",
        "--format",
        "json",
        "--format",
        "text",
    ];
    let arguments: Vec<OsString> = repeatable.into_iter().map(OsString::from).collect();
    let entry = options::entry("check").expect("check entry");
    assert!(matches!(
        options::scan(entry, &arguments),
        Ok(Scan::Options(_))
    ));
}

/// Trace: FR-003-AC-1 / FR-004-AC-1, parse both options into the run call.
#[test]
fn run_options_keep_the_requested_engine_and_limits() {
    let args = vec![
        OsString::from("unit.fsl"),
        OsString::from("--engine"),
        OsString::from("interpreter"),
        OsString::from("--limit"),
        OsString::from("s1.input_bytes=1024"),
    ];
    let options = parse_run(&args).expect("valid run options");
    assert_eq!(options.path, std::path::Path::new("unit.fsl"));
    assert_eq!(options.engine, ExecutionEngine::Interpreter);
    assert_eq!(
        options.limits.values(),
        &[(fsl_foundation::Setting::S1InputBytes, 1024,)]
    );
    assert!(!options.providers.given());
}

/// Trace: FR-006-AC-24, FR-014-AC-6; accept only one explicitly named config path.
#[test]
fn run_options_accept_one_provider_config_path() {
    let args = vec![
        OsString::from("unit.fsl"),
        OsString::from("--provider-config"),
        OsString::from("providers.json"),
    ];
    let options = parse_run(&args).expect("valid provider config path");
    assert_eq!(
        options.providers.config.as_deref(),
        Some(std::path::Path::new("providers.json"))
    );
}

/// Trace: FR-006-AC-24, FR-014-AC-6; malformed caller argv is rejected before loading.
#[test]
fn run_options_reject_missing_or_duplicate_provider_config_path() {
    let missing = vec![
        OsString::from("unit.fsl"),
        OsString::from("--provider-config"),
    ];
    assert_eq!(
        parse_run(&missing).err(),
        Some(OptionRefusal::Usage(
            "--provider-config requires a path".to_owned()
        ))
    );

    let duplicate = vec![
        OsString::from("unit.fsl"),
        OsString::from("--provider-config"),
        OsString::from("one.json"),
        OsString::from("--provider-config"),
        OsString::from("two.json"),
    ];
    assert!(matches!(
        parse_run(&duplicate).err(),
        Some(OptionRefusal::Usage(message))
            if message.starts_with("--provider-config may be supplied only once")
    ));
}

/// Trace: FR-006-AC-29; a refused `--provider-limit` is its own refusal,
/// with empty stdout, not a usage refusal.
#[test]
fn run_options_refuse_a_malformed_provider_limit() {
    let args = vec![
        OsString::from("unit.fsl"),
        OsString::from("--provider-limit"),
        OsString::from("deadline_ms=010"),
    ];
    assert!(matches!(
        parse_run(&args).err(),
        Some(OptionRefusal::Quiet(message))
            if message.contains("--provider-limit `deadline_ms=010`")
    ));
}

/// Trace: FR-002-AC-45, the step is a positive integer and absent by default.
#[test]
fn run_options_take_a_positive_stop_at_step() {
    let parse = |step: &str| {
        parse_run(&[
            OsString::from("unit.fsl"),
            OsString::from("--stop-at-step"),
            OsString::from(step),
        ])
    };
    assert_eq!(
        parse("3")
            .expect("a positive step")
            .stop_at_step
            .map(|stop| stop.step.get()),
        Some(3)
    );
    assert!(parse("0").is_err());
    assert!(parse("two").is_err());
    let unset = parse_run(&[OsString::from("unit.fsl")]).expect("no flag");
    assert!(unset.stop_at_step.is_none());
}

/// Trace: FR-004-AC-2, an unknown engine fails before any source stage.
#[test]
fn run_options_refuse_unknown_engine_values() {
    let args = vec![
        OsString::from("unit.fsl"),
        OsString::from("--engine"),
        OsString::from("gpu"),
    ];
    assert!(parse_run(&args).is_err());
}

/// Trace: FR-003-AC-3, the bounded read includes input exactly at its limit.
#[test]
fn bounded_source_read_accepts_bytes_at_the_limit() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ir608-run.fsl");
    let expected = std::fs::read(path).expect("fixture source");
    assert_eq!(
        read_source(path, expected.len()).expect("source at limit"),
        expected
    );
}

/// Trace: FR-003-AC-3, over-limit read buffers only the one-byte sentinel.
#[test]
fn bounded_source_read_captures_one_sentinel_byte_over_limit() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ir608-run.fsl");
    let expected = std::fs::read(path).expect("fixture source");
    let limit = 8;
    assert!(
        expected.len() > limit * 10,
        "fixture exceeds the buffer bound"
    );
    let actual = read_source(path, limit).expect("source over limit");
    assert_eq!(
        actual.len(),
        limit + 1,
        "read is bounded to the limit plus one sentinel byte"
    );
    assert_eq!(actual, expected[..=limit]);
}

fn commands() -> Vec<(&'static str, &'static str)> {
    Verb::ALL
        .into_iter()
        .map(|verb| (verb.name(), verb.help_description()))
        .collect()
}

/// Trace: FR-002-AC-24; a table copy without an option makes the parser
/// refuse it and the generated help omit it.
#[test]
fn removing_a_table_option_removes_it_from_parser_and_help() {
    for entry in options::table() {
        for option in &entry.options {
            let mut arguments = vec![OsString::from(option.name)];
            if option.value.is_some() {
                arguments.push(OsString::from("value"));
            }
            assert!(
                matches!(options::scan(entry, &arguments), Ok(Scan::Options(_))),
                "{} rejects its own {}",
                entry.verb,
                option.name
            );
            let copy = entry.without(option.name);
            let refusal = options::scan(&copy, &arguments)
                .expect_err("the parser refuses an option outside its entry");
            assert!(refusal.message().contains(option.name), "{refusal:?}");
            let tables: Vec<options::VerbEntry> = options::table()
                .iter()
                .map(|other| {
                    if other.verb == entry.verb {
                        copy.clone()
                    } else {
                        other.clone()
                    }
                })
                .collect();
            let help = options::root_help(&tables, &commands());
            let heading = format!("{} options:", entry.verb);
            let section = help
                .split("\n\n")
                .find(|section| section.starts_with(&heading))
                .expect("the verb section");
            assert!(
                section.lines().all(|line| line != option.help_line()),
                "{} help still lists {}",
                entry.verb,
                option.name
            );
        }
    }
}

/// Trace: FR-002-AC-24; no option name is spelled outside the table.
#[test]
fn no_option_literal_appears_outside_the_table() {
    let literal = regex::Regex::new(r#""--?[A-Za-z]"#).expect("pattern");
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in std::fs::read_dir(&directory).expect("read src") {
        let path = entry.expect("directory entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if name == "options.rs" || path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("read source");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        for (number, line) in production.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            assert!(
                !literal.is_match(line),
                "{name}:{} spells an option outside the table: {line}",
                number + 1
            );
        }
    }
}

fn linked_identities(registry: &fsl_route::Registry) -> std::collections::BTreeSet<String> {
    registry
        .descriptors()
        .filter(|descriptor| descriptor.origin() == fsl_route::ProviderOrigin::Linked)
        .map(|descriptor| descriptor.id().as_str().to_owned())
        .collect()
}

/// Each route's registry, taken from the route's own code, is part of
/// `linked_set()`'s registry, and together they cover it: analyze negotiation
/// (`AnalyzeNegotiation::fsl`), the engines a run registers (`run_engines`)
/// and the registry `generate` routes over (`generation_providers`). A linked
/// provider registered inline in one route is not in `linked_set()` and fails
/// the subset check.
#[test]
#[trace("FR-002-AC-40")]
fn every_route_registry_is_part_of_the_one_linked_set() {
    let all = linked_identities(
        &filament_driver::linked_set()
            .expect("the linked set builds")
            .registry()
            .expect("the linked registry builds"),
    );

    let negotiation: std::collections::BTreeSet<String> =
        filament_driver::AnalyzeNegotiation::fsl()
            .expect("the engines register")
            .manifest()
            .iter()
            .map(|descriptor| descriptor.identity().to_owned())
            .collect();
    let mut run = fsl_analyze::analyze::Engines::fsl().expect("the FSL engines");
    for engine in filament_driver::run_engines(Vec::new()).expect("the engines register") {
        run.with(engine).expect("a new backend");
    }
    let run: std::collections::BTreeSet<String> = run
        .registrations()
        .map(|descriptor| descriptor.id().as_str().to_owned())
        .collect();
    let generate = linked_identities(
        super::commands::generation_providers(&[], &[])
            .ok()
            .expect("the generate route registry builds")
            .registry(),
    );

    for (route, identities) in [
        ("negotiation", &negotiation),
        ("run engines", &run),
        ("generate", &generate),
    ] {
        assert!(
            identities.is_subset(&all),
            "{route}: {identities:?} in {all:?}"
        );
    }
    let union: std::collections::BTreeSet<String> = negotiation
        .union(&run)
        .chain(generate.iter())
        .cloned()
        .collect();
    assert_eq!(union, all);
    assert!(all.contains("kani") && all.contains("fsl-hybrid-reference"));
}

#[test]
#[trace("FR-002-AC-44")]
fn pre_cancelled_export_returns_cancelled_and_publishes_no_output() {
    use filament_exact::{Cancel, CancelCause};
    use fsl_command::command::{ExportSelection, RequestOverrides, RunCause, RunLimits};

    let directory = tempfile::tempdir().unwrap();
    let request_path = directory.path().join("not-read.json");
    let output_path = directory.path().join("exported.rs");
    let mut negotiation = filament_driver::AnalyzeNegotiation::fsl().unwrap();
    let overrides = RequestOverrides {
        output: Some(&output_path),
        ..RequestOverrides::default()
    };

    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let error = super::commands::run_export_request(
        &request_path,
        &mut negotiation,
        RunLimits::default(),
        overrides,
        ExportSelection::Ordinary,
        &cancel,
    )
    .expect_err("a pre-cancelled export stops before reading or publishing");
    assert!(matches!(
        error.cause,
        RunCause::InputCancelled {
            cause: CancelCause::Requested,
            ..
        }
    ));
    assert!(!output_path.exists());
}
