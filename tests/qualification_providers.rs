// SPDX-License-Identifier: AGPL-3.0-or-later
//! Caller-configured providers through the production qualification host.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use filament_driver::qualification::DriverAnalysis;
use filament_exact::Cancel;
use fsl_analyze::analyze::{BackendTool, Engine};
use fsl_analyze::provider::{
    ExternalProvider, ProviderAnswer, ProviderLimits, ProviderOptions, ProviderRequest,
    ProviderVerdict,
};
use fsl_command::command::{CommandLimits, RunLimits};
use fsl_foundation::budget::{OutputAdmission, OutputAdmissionFailure};
use fsl_qualification::qualify::{NativeAnalysis, NativeCompositionRequest};
use fsl_route::{BackendDescriptor, Candidate, Mode, ProviderOrigin};
use ix_trace_rs::trace;
use serde_json::{Value, json};

const BACKEND: &str = "qualification.configured-provider";

#[derive(Debug)]
struct UndecidedProvider {
    seen: Arc<Mutex<Vec<ProviderLimits>>>,
}

impl ExternalProvider for UndecidedProvider {
    fn settle(
        &self,
        request: &ProviderRequest<'_>,
        _cancel: &Cancel,
        _output_admission: &mut OutputAdmission,
    ) -> Result<Vec<ProviderAnswer>, OutputAdmissionFailure> {
        self.seen.lock().unwrap().push(request.limits());
        Ok(request
            .items()
            .iter()
            .map(|item| {
                ProviderAnswer::new(item.index(), item.kind(), ProviderVerdict::Unknown).unwrap()
            })
            .collect())
    }
}

fn request() -> (tempfile::TempDir, std::path::PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("unit.native"),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile values = \"filament.value.complete/v1\";\n\
         function Law using values(n: Integer): Boolean pure { n + 1 > n }\n\
         function sq using values(x: Int[0, 9]): Integer pure { (x + 1) * (x + 1) }\n",
    )
    .unwrap();
    let path = directory.path().join("analyze.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "format":"native-analyze/1",
            "request":{
                "program":{"source":{"file":"unit.native","authority":"test",
                    "identity":"qualification/configured","document":"Unit","formal_revision":1}},
                "items":[{"claim":"Law","kind":"value-validity","backend":BACKEND}]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    (directory, path)
}

fn analyze(host: &DriverAnalysis, path: &std::path::Path) -> Value {
    let result = host
        .analyze(
            path,
            RunLimits::default(),
            &CommandLimits::analyze(),
            &Cancel::new(),
        )
        .expect("the source and native request are admitted");
    serde_json::from_slice(&result.value.to_bytes().unwrap()).unwrap()
}

fn configured() -> (
    DriverAnalysis,
    Arc<Mutex<Vec<ProviderLimits>>>,
    ProviderOptions,
) {
    let descriptor = BackendDescriptor::new(
        Candidate::new(fsl_foundation::BackendId::new(BACKEND)),
        ProviderOrigin::Process,
        fsl_route::ProviderParty::ThirdParty,
        [Mode::Unbounded, Mode::Bounded].map(|mode| {
            (
                filament_checked::model::capability::Capability::ValueValidity,
                mode,
            )
        }),
        Some(BTreeSet::from([fsl_foundation::bound::DomainKind::Integer])),
        None,
    )
    .unwrap();
    let negotiation = filament_driver::AnalyzeNegotiation::with_providers([&descriptor]).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = Engine::external(
        descriptor,
        BackendTool::new("qualification-configured-fixture", "1").unwrap(),
        Box::new(UndecidedProvider {
            seen: Arc::clone(&seen),
        }),
    )
    .unwrap();
    let options = ProviderOptions {
        provider_limits: ProviderLimits {
            max_frame_bytes: 1_234_567,
            deadline_ms: 120_000,
            ..ProviderLimits::default()
        },
        ..ProviderOptions::default()
    };
    let host = DriverAnalysis::with_providers(negotiation, vec![provider], options);
    (host, seen, options)
}

#[test]
#[trace("FR-022-AC-14", "FSL-FR-567-AC-12")]
fn configured_provider_and_limits_reach_repeated_hosted_analysis() {
    let (host, seen, options) = configured();
    let (_directory, path) = request();
    for call in 1..=2 {
        let outcome = analyze(&host, &path);
        assert_eq!(seen.lock().unwrap().len(), call, "{outcome}");
        assert_eq!(outcome["items"][0]["record"]["result"], "inconclusive");
        assert_eq!(outcome["items"][0]["record"]["backend"], BACKEND);
        assert!(
            outcome["registry"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["backend"] == BACKEND)
        );
    }
    assert_eq!(*seen.lock().unwrap(), vec![options.provider_limits; 2]);
}

#[test]
#[trace("FR-022-AC-14")]
fn default_host_keeps_the_configured_provider_list_empty() {
    let (_directory, path) = request();
    let outcome = analyze(&DriverAnalysis::default(), &path);
    assert_eq!(
        outcome["items"][0]["record"]["diagnostic"]["cause"],
        "unknown-backend"
    );
    assert!(
        !outcome["registry"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["backend"] == BACKEND)
    );
}

#[test]
#[trace("FR-022-AC-14")]
fn configured_provider_reaches_the_provider_aware_run_port() {
    let (host, seen, options) = configured();
    let (_directory, path) = request();
    let mut request: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    request["format"] = json!("native-run/1");
    request["request"]["models"] = json!([]);
    request["request"].as_object_mut().unwrap().remove("items");
    request["request"]["call"] = json!({"function":"sq",
        "arguments":[{"parameter":"x","value":{"type":"integer","value":"3"}}],
        "requirements":{"backend":BACKEND}});
    std::fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let result = host
        .run_specialized(
            &path,
            RunLimits::default(),
            &fsl_command::command::RequestOverrides::default(),
            &Cancel::new(),
        )
        .expect("the actual provider-aware run admits the request");
    let document = result
        .outcome
        .expect("the function run retains its actual lifecycle outcome");
    let outcome_bytes = fsl_command::outcome_format::outcome_document_bytes(&document)
        .expect("the actual provider-aware outcome encodes");
    let outcome: Value = serde_json::from_slice(&outcome_bytes).unwrap();
    assert_eq!(
        outcome["items"][0]["record"]["backend"], BACKEND,
        "{outcome}"
    );
    assert_eq!(*seen.lock().unwrap(), vec![options.provider_limits]);
}

const COMPOSITION_ROOT: &str = "proposals/conformance-corpus-v1/drafts/protocol-residuals/";
const COMPOSITION_INPUT_ROOT: &str = "proposals/conformance-corpus-v1/fixtures/";

fn composition_fixture(
    certified: bool,
) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let directory = xtask::published_fspec::directory("proposals/conformance-corpus-v1/");
    let root = directory.path().join(COMPOSITION_INPUT_ROOT);
    let path = root.join("inputs/composition-context-analyze.json");
    let mut request: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    if certified {
        request["request"]
            .as_object_mut()
            .unwrap()
            .remove("require_certified");
        let source = path.with_file_name(
            request["request"]["program"]["source"]["file"]
                .as_str()
                .unwrap(),
        );
        let text = std::fs::read_to_string(&source).unwrap();
        let header = "language \"ix:native\" edition \"1-draft\";";
        assert!(text.starts_with(header));
        std::fs::write(
            &source,
            text.replacen(
                header,
                &format!("{header}\nprofile assurance = \"filament.assurance.certified/v1\";"),
                1,
            ),
        )
        .unwrap();
        std::fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    }
    let mut compile = serde_json::Map::new();
    for name in [
        "program",
        "models",
        "libraries",
        "refinement_internals",
        "clocks",
    ] {
        if let Some(value) = request["request"].get(name) {
            compile.insert(name.to_owned(), value.clone());
        }
    }
    compile.insert(
        "output".to_owned(),
        json!({"package":"composition-package.json"}),
    );
    compile.insert("handoff".to_owned(), json!({"directory":"composition-handoff", "package_name":"analyze-unit", "native_join":{"storage":16777216_u64}}));
    let compile_path = path.with_file_name("compile-composition.json");
    std::fs::write(
        &compile_path,
        serde_json::to_vec(&json!({"format":"native-compile/1","request":compile})).unwrap(),
    )
    .unwrap();
    fsl_command::command::compile(&fsl_command::command::CompileRequest::new(&compile_path))
        .expect("genuine public package compilation");
    let selected = request["request"].as_object_mut().unwrap();
    for name in ["program", "libraries", "refinement_internals"] {
        selected.remove(name);
    }
    selected.insert(
        "package".to_owned(),
        json!({"directory":"composition-handoff"}),
    );
    let package = path.with_file_name("package-composition.json");
    std::fs::write(&package, serde_json::to_vec(&request).unwrap()).unwrap();
    (directory, path, package)
}

fn composition_bytes(directory: &tempfile::TempDir, folder: &str, name: &str) -> Vec<u8> {
    std::fs::read(
        directory
            .path()
            .join(COMPOSITION_ROOT)
            .join(folder)
            .join(name),
    )
    .unwrap()
}

fn settle(
    host: &DriverAnalysis,
    path: &std::path::Path,
    bytes: &[u8],
) -> Result<fsl_replay_planner::planner::PlannerResult, Box<fsl_command::command::RunError>> {
    let caller = CommandLimits::analyze();
    let cancel = Cancel::new();
    let read_limits = fsl_replay_planner::planner::ReadLimits::default();
    host.settle_composition(NativeCompositionRequest {
        path,
        limits: RunLimits::default(),
        caller: &caller,
        cancel: &cancel,
        request_index: 0,
        settlement: bytes,
        read_limits: &read_limits,
        budget: fsl_replay_planner::planner::Budget::default(),
    })
}

fn composition_projection(result: &fsl_replay_planner::planner::PlannerResult) -> Value {
    use fsl_replay_planner::planner::DischargeSource;
    let discharge = result
        .discharge
        .as_ref()
        .expect("proved composition retains its discharge");
    json!({
        "value":result.value.as_str(),
        "basis":result.value.basis().as_str(),
        "certification":result.certification.map(|value| value.as_str()),
        "slots":result.slots.iter().map(|slot| json!({"slot":slot.slot,"value":slot.value.as_str()})).collect::<Vec<_>>(),
        "discharge":discharge.entries.iter().map(|entry| {
            let source = match &entry.source {
                DischargeSource::OwnResult => json!({"type":"own-result"}),
                DischargeSource::Pool(index) => json!({"type":"pool","index":index}),
                other => panic!("independent corpus expects own-result or pool discharge: {other:?}"),
            };
            json!({"slot":entry.slot,"role":entry.role.as_str(),"source":source,"relation":entry.relation.as_str()})
        }).collect::<Vec<_>>()
    })
}

#[test]
#[trace("FR-022-AC-15")]
fn hosted_composition_preserves_public_vector_and_refusal_oracles_for_source_and_package() {
    use fsl_analyze::analyze::document::CompositionSettlementRefusal;
    use fsl_command::command::RunCause;
    let (directory, source, package) = composition_fixture(false);
    let (host, _, _) = configured();
    for path in [source, package] {
        for (input, expected) in [
            ("composition-settlement.json", "composition-positive.json"),
            (
                "composition-wrong-subject.json",
                "composition-wrong-subject.json",
            ),
            (
                "composition-wrong-assumptions.json",
                "composition-wrong-assumptions.json",
            ),
        ] {
            let bytes = composition_bytes(&directory, "inputs", input);
            let oracle: Value =
                serde_json::from_slice(&composition_bytes(&directory, "expected", expected))
                    .unwrap();
            match settle(&host, &path, &bytes) {
                Ok(result) => {
                    assert_eq!(input, "composition-settlement.json");
                    assert_eq!(composition_projection(&result), oracle);
                }
                Err(error) => {
                    let RunCause::AnalyzeComposition(refusal) = &error.cause else {
                        panic!("original composition refusal: {error:?}")
                    };
                    let CompositionSettlementRefusal::Request(refusal) = refusal.as_ref() else {
                        panic!("original request refusal: {refusal:?}")
                    };
                    assert_eq!(
                        json!({"code":refusal.code(),"cause":refusal.cause(),"pointer":refusal.pointer()}),
                        oracle
                    );
                    let original = fsl_command::command::with_analyze_execution(
                        &path,
                        RunLimits::default(),
                        &CommandLimits::analyze(),
                        &filament_driver::AnalyzeNegotiation::fsl().unwrap(),
                        filament_driver::run_engines(Vec::new()).unwrap(),
                        &ProviderOptions::default(),
                        &Cancel::new(),
                        |operation| {
                            operation.settle_composition(
                                0,
                                &bytes,
                                &fsl_replay_planner::planner::ReadLimits::default(),
                                fsl_replay_planner::planner::Budget::default(),
                            )
                        },
                    )
                    .unwrap()
                    .unwrap_err();
                    let sources = |sources: &fsl_command::Sources| {
                        sources
                            .as_slice()
                            .iter()
                            .map(|source| {
                                (
                                    source.identity().clone(),
                                    source.path().to_owned(),
                                    source.text().to_owned(),
                                )
                            })
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(sources(&error.sources), sources(&original.sources));
                }
            }
        }
    }
}

#[test]
#[trace("FR-022-AC-15")]
fn hosted_composition_preserves_original_require_certified_policy() {
    let (directory, source, package) = composition_fixture(true);
    let bytes = composition_bytes(&directory, "inputs", "composition-settlement.json");
    for path in [source, package] {
        let request: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(request["request"].get("require_certified").is_none());
        let result = settle(&DriverAnalysis::default(), &path, &bytes).unwrap();
        assert_eq!(result.value.as_str(), "inconclusive");
        assert!(result.certification.is_none());
        assert_eq!(
            result.cause.unwrap().to_wire().unwrap().1["type"],
            "proof-not-certified"
        );
    }
}

#[test]
#[trace("FR-022-AC-15")]
fn hosted_composition_forwards_selection_read_budget_native_limits_and_cancellation() {
    use fsl_analyze::analyze::document::CompositionSettlementRefusal;
    use fsl_command::command::RunCause;
    let (directory, source, package) = composition_fixture(false);
    let bytes = composition_bytes(&directory, "inputs", "composition-settlement.json");
    let host = DriverAnalysis::default();
    for path in [source, package] {
        let call = |index, read, budget, caller: &CommandLimits, cancel: &Cancel| {
            host.settle_composition(NativeCompositionRequest {
                path: &path,
                limits: RunLimits::default(),
                caller,
                cancel,
                request_index: index,
                settlement: &bytes,
                read_limits: &read,
                budget,
            })
        };
        let caller = CommandLimits::analyze();
        let error = call(
            99,
            fsl_replay_planner::planner::ReadLimits::default(),
            fsl_replay_planner::planner::Budget::default(),
            &caller,
            &Cancel::new(),
        )
        .unwrap_err();
        assert!(
            matches!(error.cause, RunCause::AnalyzeComposition(ref refusal) if matches!(refusal.as_ref(), CompositionSettlementRefusal::Selection))
        );
        let error = call(
            0,
            fsl_replay_planner::planner::ReadLimits { input_bytes: 1 },
            fsl_replay_planner::planner::Budget::default(),
            &caller,
            &Cancel::new(),
        )
        .unwrap_err();
        assert!(
            matches!(error.cause, RunCause::AnalyzeComposition(ref refusal) if matches!(refusal.as_ref(), CompositionSettlementRefusal::Request(_))),
            "{error:?}"
        );
        // The request's explicit bound takes precedence over the fallback budget.
        let mut bounded: Value = serde_json::from_slice(&bytes).unwrap();
        bounded.as_object_mut().unwrap().remove("limits");
        let bounded_bytes = serde_json::to_vec(&bounded).unwrap();
        let cancel = Cancel::new();
        let read_limits = fsl_replay_planner::planner::ReadLimits::default();
        let result = host
            .settle_composition(NativeCompositionRequest {
                path: &path,
                limits: RunLimits::default(),
                caller: &caller,
                cancel: &cancel,
                request_index: 0,
                settlement: &bounded_bytes,
                read_limits: &read_limits,
                budget: fsl_replay_planner::planner::Budget { max_work: 0 },
            })
            .unwrap();
        assert_eq!(result.value.as_str(), "incomplete");
        let cancel = Cancel::new();
        cancel.cancel(filament_exact::CancelCause::Requested);
        let error = call(
            0,
            fsl_replay_planner::planner::ReadLimits::default(),
            fsl_replay_planner::planner::Budget::default(),
            &caller,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(error.cause.code().as_str(), "cancelled");
        let mut bounded = CommandLimits::analyze();
        bounded
            .set(
                fsl_foundation::SettingName::Stage(fsl_foundation::Setting::I2WorkUnits),
                1,
            )
            .unwrap();
        let error = call(
            0,
            fsl_replay_planner::planner::ReadLimits::default(),
            fsl_replay_planner::planner::Budget::default(),
            &bounded,
            &Cancel::new(),
        )
        .unwrap_err();
        assert_eq!(
            error.cause.code().as_str(),
            "stage_limit_exceeded",
            "{error:?}"
        );
    }
}
