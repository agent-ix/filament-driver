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
use fsl_route::{BackendDescriptor, Candidate, Mode, ProviderOrigin};
use ix_trace_rs::trace;
use serde_json::{json, Value};
use xtask::qualify::NativeAnalysis;

const BACKEND: &str = "qualification.configured-provider";

#[derive(Debug)]
struct UndecidedProvider {
    seen: Arc<Mutex<Vec<ProviderLimits>>>,
}

impl ExternalProvider for UndecidedProvider {
    fn settle(&self, request: &ProviderRequest<'_>, _cancel: &Cancel) -> Vec<ProviderAnswer> {
        self.seen.lock().unwrap().push(request.limits());
        request
            .items()
            .iter()
            .map(|item| ProviderAnswer::new(item.index(), ProviderVerdict::Unknown).unwrap())
            .collect()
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
        [Mode::Unbounded, Mode::Bounded]
            .map(|mode| (fsl_semantics::check::Capability::ValueValidity, mode)),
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
        assert!(outcome["registry"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["backend"] == BACKEND));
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
    assert!(!outcome["registry"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["backend"] == BACKEND));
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
    let outcome: Value = serde_json::from_slice(
        &result
            .outcome
            .expect("the function run retains its actual lifecycle outcome")
            .to_bytes()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        outcome["items"][0]["record"]["backend"], BACKEND,
        "{outcome}"
    );
    assert_eq!(*seen.lock().unwrap(), vec![options.provider_limits]);
}
