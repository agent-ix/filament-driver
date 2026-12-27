// SPDX-License-Identifier: AGPL-3.0-or-later
//! Generate-route controls: the package-route claim names and the lowered
//! temporal clause controls (QSL-4203).

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "fixture and assertion failures are the test report"
)]

use std::sync::Arc;

use filament_driver::{
    build_linked_providers, build_registry, AdmittedAotFunction, AotInputRefusal, GenerateDriver,
    GeneratePreparedState, ProviderManifest,
};
use filament_exact::{Cancel, NodeKey};
use fsl_command::command::{self, CommandLimits, GenerateRunFailure, RunLimits};
use ix_trace_rs::trace;

#[path = "common/dependency_fixtures.rs"]
mod dependency_fixtures;
#[path = "common/units.rs"]
mod units;
use serde_json::{json, Value};

/// A linked Kani descriptor that advertises temporal satisfaction.
fn kani_registry() -> filament_driver::LinkedProviders<'static> {
    temporal_registry("kani", fsl_route::ProviderOrigin::Linked)
}

/// A descriptor `identity` of `origin` that advertises bounded temporal
/// satisfaction, the registry's only provider. FSL requires a
/// `fairness_kinds` member for that kind, which the manifest-only registry
/// constructor cannot carry, so the descriptor is built directly.
fn temporal_registry(
    identity: &str,
    origin: fsl_route::ProviderOrigin,
) -> filament_driver::LinkedProviders<'static> {
    let mut linked = build_linked_providers(&[]).expect("empty linked provider set");
    register_temporal_provider(&mut linked, identity, origin);
    linked
}

fn register_temporal_provider(
    linked: &mut filament_driver::LinkedProviders<'static>,
    identity: &str,
    origin: fsl_route::ProviderOrigin,
) {
    let fairness = [
        fsl_route::FairnessLabel::Text("weak"),
        fsl_route::FairnessLabel::Text("strong"),
    ];
    let domains = ["integer"];
    let descriptor = fsl_route::descriptor_from_manifest(
        fsl_route::Candidate::new(fsl_foundation::BackendId::new(identity)),
        origin,
        fsl_route::ProviderParty::FirstParty,
        [(Some("temporal-satisfaction"), Some("bounded"))],
        fsl_route::ManifestMembers {
            domains: Some(&domains),
            fairness_kinds: Some(fsl_route::FairnessKindsMember::List(&fairness)),
            ..fsl_route::ManifestMembers::default()
        },
    )
    .expect("FSL admits the linked temporal descriptor");
    let wire = serde_json::to_vec(&json!({
        "backend":identity,
        "advertises":[{"kind":"temporal-satisfaction","mode":"bounded"}],
        "domains":["integer"],
        "fairness_kinds":["weak","strong"],
        "tool":{"name":"filament-driver","version":env!("CARGO_PKG_VERSION")}
    }))
    .expect("encode the linked temporal descriptor");
    let manifest = ProviderManifest {
        identity: identity.to_owned(),
        advertises: vec![(
            Some("temporal-satisfaction".to_owned()),
            Some("bounded".to_owned()),
        )],
        domains: Some(vec!["integer".to_owned()]),
        bounds: None,
        fairness_kinds: Some(vec!["weak".to_owned(), "strong".to_owned()]),
        wire: Some(Arc::<[u8]>::from(wire)),
    };
    linked
        .register_admitted([(descriptor, manifest)])
        .expect("the linked temporal descriptor is admitted");
}

#[test]
fn a_descriptor_with_fairness_kinds_admits_a_temporal_kani_provider() {
    let linked = kani_registry();
    let admitted = linked.registry();
    assert_eq!(admitted.descriptors().count(), 1);
    assert_eq!(admitted.manifests().len(), 1);
    assert_eq!(admitted.manifests()[0].identity, "kani");
}

#[test]
fn an_unreadable_request_fails_as_typed_input_admission() {
    let linked = kani_registry();
    let mut executor = GenerateDriver::new(linked.registry(), &CommandLimits::generate());
    let missing = std::env::temp_dir().join("qsl4100-generate-request-does-not-exist.json");
    let failure = command::generate_from_path(
        &missing,
        None,
        &mut executor,
        &CommandLimits::generate(),
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect_err("a missing request file is not an outcome");
    assert!(
        matches!(failure, GenerateRunFailure::InputAdmission(_)),
        "{failure:?}"
    );
}

/// A linked Kani descriptor that advertises value-validity, as the shipped
/// `fsl generate` registry does.
fn value_validity_registry() -> filament_driver::LinkedProviders<'static> {
    let domains = ["integer"];
    let descriptor = fsl_route::descriptor_from_manifest(
        fsl_route::Candidate::new(fsl_foundation::BackendId::new("kani")),
        fsl_route::ProviderOrigin::Linked,
        fsl_route::ProviderParty::FirstParty,
        [(Some("value-validity"), Some("bounded"))],
        fsl_route::ManifestMembers {
            domains: Some(&domains),
            ..fsl_route::ManifestMembers::default()
        },
    )
    .expect("FSL admits the linked Kani value-validity descriptor");
    let wire = serde_json::to_vec(&json!({
        "backend":"kani",
        "advertises":[{"kind":"value-validity","mode":"bounded"}],
        "domains":["integer"],
        "tool":{"name":"filament-driver","version":env!("CARGO_PKG_VERSION")}
    }))
    .expect("encode the linked Kani descriptor");
    let manifest = ProviderManifest {
        identity: "kani".to_owned(),
        advertises: vec![(
            Some("value-validity".to_owned()),
            Some("bounded".to_owned()),
        )],
        domains: Some(vec!["integer".to_owned()]),
        bounds: None,
        fairness_kinds: None,
        wire: Some(Arc::<[u8]>::from(wire)),
    };
    let mut linked = build_linked_providers(&[]).expect("empty linked provider set");
    linked
        .register_admitted([(descriptor, manifest)])
        .expect("the linked Kani descriptor is admitted");
    linked
}

/// Settle `claims` (all `value-validity`, backend kani, proof-harness) over
/// the package route of a handoff compiled from a unit with a Boolean
/// function `Small`.
fn package_route_result(claims: &[&str]) -> command::GenerateResult {
    package_route_result_to(claims, None).0
}

/// As [`package_route_result`], writing to `output` when it is given.
fn package_route_result_to(
    claims: &[&str],
    output: Option<&std::path::Path>,
) -> (command::GenerateResult, tempfile::TempDir) {
    package_route_result_with(
        claims,
        output,
        fsl_foundation::setting::default_value_limits(),
    )
}

/// As [`package_route_result_to`], with the driver callback bounded by
/// `value_limits`. FSL's own admission keeps its defaults.
fn package_route_result_with(
    claims: &[&str],
    output: Option<&std::path::Path>,
    value_limits: filament_exact::ValueLimits,
) -> (command::GenerateResult, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("a scratch directory");
    std::fs::write(
        directory.path().join("unit.native"),
        include_str!("fixtures/generate_value_clause/unit.native"),
    )
    .expect("write the unit");
    let compile = directory.path().join("compile.json");
    std::fs::write(
        &compile,
        json!({"format":"native-compile/1","request":{
            "models":[],
            "program":{"source":{"file":"unit.native","authority":"agent-ix",
                "identity":"test:claims","document":"Claims","formal_revision":1}},
            "handoff":{"directory":"handoff","package_name":"test:claims",
                "native_join":{"storage":16777216_u64}}
        }})
        .to_string(),
    )
    .expect("write the compile request");
    command::compile(&command::CompileRequest::new(&compile))
        .expect("the strict package fixture emits");
    let items: Vec<_> = claims
        .iter()
        .map(|claim| {
            json!({"claim":claim,"kind":"value-validity","backend":"kani","target":"proof-harness"})
        })
        .collect();
    let request = directory.path().join("generate.json");
    std::fs::write(
        &request,
        json!({"format":"native-generate/1","request":{
            "models":[],
            "package":{"directory":"handoff"},
            "kani":{"memory_bytes":1048576,"wall_clock_ms":0,
                "subject_path":"crate::subject","unwind":1},
            "items":items
        }})
        .to_string(),
    )
    .expect("write the generate request");
    let linked = value_validity_registry();
    let mut executor = GenerateDriver::new(linked.registry(), &CommandLimits::generate())
        .with_value_limits(value_limits);
    let result = command::generate_from_path(
        &request,
        output,
        &mut executor,
        &CommandLimits::generate(),
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect("a typed outcome");
    (result, directory)
}

/// The caller's value limits bound the driver's own part of `generate`. FSL
/// admits the request under its defaults here, so only the callback can stop.
#[test]
#[trace("TC-010", "FR-003-AC-10")]
fn caller_value_limits_stop_the_generate_callback_as_incomplete() {
    let mut limits = fsl_foundation::setting::default_value_limits();
    limits.text_input_bytes = 0;
    limits.text_scalars = 0;
    limits.value_occurrences = 0;
    let (result, _directory) = package_route_result_with(&["Small"], None, limits);
    let item = &result.outcome.items()[0];
    assert_eq!(item["result"], "incomplete", "{item}");
    assert!(result.outcome.artifacts().is_empty());
}

/// Each item's first diagnostic cause for `package_route_result`.
fn package_route_causes(claims: &[&str]) -> Vec<String> {
    package_route_result(claims)
        .outcome
        .items()
        .iter()
        .map(|item| {
            item["diagnostics"][0]["cause"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

/// A `value-validity` item naming a function resolves through the package
/// route's `claim_route`, so it no longer settles with the claim-name
/// `invalid-request` cause; a name no declaration carries still does, for
/// that item only. What settles the function item afterwards is the backend
/// negotiation, not name resolution.
#[test]
#[trace("FSpec-FR-834-AC-23")]
fn a_function_claim_name_resolves_on_the_package_route_and_an_unknown_name_does_not() {
    let causes = package_route_causes(&["Small", "Missing"]);
    assert_eq!(causes.len(), 2);
    assert_ne!(causes[0], "invalid-request", "{causes:?}");
    assert_eq!(causes[1], "invalid-request", "{causes:?}");
}

/// The source route must resolve every item's claim, capability and named
/// backend before packing selected requirements. Keep a valid selected item
/// after three independently rejected requests to verify its original index
/// survives that selection step.
#[test]
#[trace("FSpec-FR-834-AC-1", "FSpec-FR-834-AC-6")]
fn source_route_selects_claim_kind_and_backend_with_original_request_indexes() {
    let directory = TestDirectory::new();
    std::fs::write(directory.path().join("unit.native"), UNIT).expect("write source unit");
    let request = json!({
        "models": [],
        "program": {"source": source_reference()},
        "clocks": {"events":{"kind":"event_position","sequence_authority":"events"}},
        "kani": {
            "memory_bytes":1048576,
            "wall_clock_ms":0,
            "subject_path":"crate::subject",
            "unwind":1
        },
        "items": [
            {"claim":"Missing","kind":"temporal-satisfaction","backend":"kani","target":"proof-harness"},
            {"claim":"Unused","kind":"value-validity","backend":"kani","target":"proof-harness"},
            {"claim":"Unused","kind":"temporal-satisfaction","backend":"bad backend","target":"proof-harness"},
            {"claim":"Unused","kind":"temporal-satisfaction","backend":"kani","target":"proof-harness"}
        ]
    });
    let path = request_path(directory.path(), "source-generate.json", request);
    let linked = kani_registry();
    let result = generate(&path, linked.registry());

    let items = result.outcome.items();
    assert_eq!(items.len(), 4, "{items:?}");
    assert_eq!(items[0]["request_index"], 0, "{}", items[0]);
    assert_eq!(items[0]["result"], "invalid-request", "{}", items[0]);
    assert_eq!(
        items[0]["diagnostics"][0]["cause"], "invalid-request",
        "{}",
        items[0]
    );
    assert_eq!(
        items[0]["diagnostics"][0]["details"]["claim"], "Missing",
        "{}",
        items[0]
    );
    assert_eq!(items[1]["request_index"], 1, "{}", items[1]);
    assert_eq!(items[1]["result"], "invalid-request", "{}", items[1]);
    assert_eq!(
        items[1]["diagnostics"][0]["cause"], "invalid-request",
        "{}",
        items[1]
    );
    assert_eq!(
        items[1]["diagnostics"][0]["details"]["admitted_kind"], "value-validity",
        "{}",
        items[1]
    );
    assert_eq!(items[2]["request_index"], 2, "{}", items[2]);
    assert_eq!(items[2]["result"], "invalid-request", "{}", items[2]);
    assert_eq!(
        items[2]["diagnostics"][0]["cause"], "unknown-backend",
        "{}",
        items[2]
    );
    assert_eq!(
        items[2]["diagnostics"][0]["details"]["backend"], "bad backend",
        "{}",
        items[2]
    );
    assert_eq!(items[3]["request_index"], 3, "{}", items[3]);
    assert_eq!(
        items[3]["diagnostics"][0]["details"]["kind"], "temporal-satisfaction",
        "{}",
        items[3]
    );
    assert_eq!(items[3]["result"], "unsupported", "{}", items[3]);
    assert_eq!(
        items[3]["diagnostics"][0]["details"]["backend"], "kani",
        "{}",
        items[3]
    );
}

/// FR-834-AC-23: a Boolean function produces a Kani harness on the
/// package route. The output bytes carry the exact checked claim occurrence.
#[test]
#[trace("FSpec-FR-834-AC-23")]
fn a_boolean_function_claim_writes_a_kani_harness_from_source_and_package() {
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let output = scratch.path().join("out");
    let (result, package_directory) = package_route_result_to(&["Small"], Some(&output));
    let item = &result.outcome.items()[0];
    assert_eq!(result.exit_code, 0, "{item}");
    assert_eq!(item["result"], "generated", "{item}");
    assert_eq!(item["record"]["backend"], "kani", "{item}");
    let artifacts = item["artifacts"].as_array().expect("generated artifacts");
    let (index, harness) = artifacts
        .iter()
        .enumerate()
        .find(|(_, artifact)| artifact["kind"] == "proof-harness")
        .expect("generated Kani proof harness");
    let written = std::fs::read_to_string(output.join(format!("item-000000/artifact-{index:06}")))
        .expect("read the harness from --output");
    assert!(written.contains("#[kani::proof]"), "{harness}");
    let admitted = fsl_command::checked_handoff::compile(&package_directory.path().join("handoff"))
        .expect("the emitted handoff strictly reads back");
    let owner = units::RequestOwner::generous();
    let rows = command::GeneratePackageRequirementRows::new(
        admitted.admitted(),
        &owner.bounds,
        &owner.storage,
    );
    let command::ClaimRoute::FunctionClause(claim) = rows
        .claim_route(
            "Small",
            filament_checked::model::capability::Capability::ValueValidity,
        )
        .expect("a Boolean function resolves through claim_route")
    else {
        panic!("a function name routes as a function clause");
    };
    let expected = match &claim {
        fsl_analyze::analyze::document::ValueClaim::Clause { claim, .. } => claim,
        other => panic!("the Small clause resolves as a clause: {other:?}"),
    };
    let occurrence = expected
        .render(&owner.bounds, &owner.storage)
        .expect("the checked claim occurrence has a wire identity");
    let node = expected
        .node()
        .to_identity_text(&owner.bounds, &owner.storage)
        .expect("the checked node has a canonical text identity");
    for artifact in artifacts {
        let source_map = artifact["source_map"]
            .as_array()
            .expect("artifact source map");
        assert!(!source_map.is_empty(), "{artifact}");
        for range in source_map {
            assert_eq!(range["node"], node.as_str(), "{artifact}");
            assert_eq!(range["occurrence"], occurrence, "{artifact}");
        }
    }
    assert_eq!(harness["source_map"][0]["start"], 0, "{harness}");
    assert_eq!(harness["source_map"][0]["end"], written.len(), "{harness}");

    let source_request = package_directory.path().join("generate-source.json");
    std::fs::write(
        &source_request,
        include_str!("fixtures/generate_value_clause/generate.json"),
    )
    .expect("write the end-to-end generation example");
    let linked = value_validity_registry();
    let source_output = scratch.path().join("source-out");
    let source = generate_to(&source_request, linked.registry(), Some(&source_output));
    let item = &source.outcome.items()[0];
    assert_eq!(source.exit_code, 0, "{item}");
    let (index, harness) = item["artifacts"]
        .as_array()
        .expect("source artifacts")
        .iter()
        .enumerate()
        .find(|(_, artifact)| artifact["kind"] == "proof-harness")
        .expect("the source request generated a Kani harness");
    let source =
        std::fs::read_to_string(source_output.join(format!("item-000000/artifact-{index:06}")))
            .expect("read the source-route harness from --output");
    assert!(source.contains("#[kani::proof]"), "{harness}");
}

#[test]
#[trace("FSpec-FR-834-AC-6", "FSpec-FR-834-AC-25")]
fn generate_refuses_a_protocol_reference_without_a_checked_function_clause() {
    let directory = TestDirectory::new();
    let root = directory.path();
    let unit = r#"language "ix:native" edition "1-draft";
profile v = "filament.model.complete/v1";
profile p = "filament.protocol.finite-global/v1";
model M = "example/counter";
function Decoy using v(): Boolean pure { protocol Other }
function Selected using v(): Boolean pure { protocol Wanted }
protocol Wanted using p over (input: M::Counter) on origin {
    role Actor on M::Counter;
    run sequence Main { }
    finish End as (outcome: Boolean) { true };
}
protocol Other using p over (input: M::Counter) on origin {
    role Actor on M::Counter;
    run sequence Main { }
    finish End as (outcome: Boolean) { true };
}
"#;
    std::fs::write(root.join("unit.native"), unit).unwrap();
    std::fs::write(
        root.join("counter.json"),
        include_str!("../fsl-cli/tests/fixtures/export-counter.semantic-ir.json"),
    )
    .unwrap();
    let models = json!([{
        "format":"semantic-ir/2.0.0",
        "source":{"file":"counter.json","authority":"test","identity":"example/counter",
                  "document":"Counter","formal_revision":1}
    }]);
    let compile = root.join("compile.json");
    std::fs::write(
        &compile,
        json!({"format":"native-compile/1","request":{
            "models":models,
            "program":{"source":source_reference()},
            "handoff":{"directory":"handoff","package_name":"test:protocol-target",
                       "native_join":{"storage":16777216_u64}}
        }})
        .to_string(),
    )
    .unwrap();
    command::compile(&command::CompileRequest::new(&compile))
        .expect("compile the original protocol targets");
    let linked = value_validity_registry();
    let path = request_path(
        root,
        "generate.json",
        json!({
            "models":models,
            "package":{"directory":"handoff"},
            "kani":{"memory_bytes":1048576,"wall_clock_ms":0,"subject_path":"crate::subject","unwind":1},
            "items":[{"claim":"Selected","kind":"value-validity","backend":"kani","target":"proof-harness"}]
        }),
    );
    let output = root.join("generate-out");
    let generated = generate_to(&path, linked.registry(), Some(&output));
    let item = &generated.outcome.items()[0];
    assert_eq!(generated.exit_code, 21, "{item}");
    assert_eq!(item["result"], "unsupported", "{item}");
    assert_eq!(item["artifacts"], json!([]), "{item}");
    assert!(!output.join("item-000000").exists(), "{item}");
    let diagnostic = &item["diagnostics"][0];
    assert_eq!(
        diagnostic["cause"], "unsupported-requested-capability",
        "{item}"
    );
    assert_eq!(diagnostic["code"], "unsupported_projection", "{item}");
    assert_eq!(diagnostic["details"]["claim"], "Selected", "{item}");
    assert_eq!(
        diagnostic["details"]["claim_occurrence"]["role"], "declaration",
        "{item}"
    );
    assert!(
        diagnostic["details"].get("protocol_target").is_none(),
        "{item}"
    );
    let selected_node: Value =
        serde_json::from_str(diagnostic["details"]["claim_occurrence"]["node"].as_str().unwrap())
            .expect("the original declaration node is retained");
    assert_eq!(selected_node["path"], json!(["Selected"]), "{item}");
}

const UNIT: &str = "language \"ix:native\" edition \"1-draft\";\n\
    profile ep = \"filament.temporal.event-position.false-extension/v1\";\n\
    record Sample { ok: Boolean; }\n\
    temporal Unused using ep over (s: Sample) clock \"events\" on origin { always[0, 1] holds(s.ok) }\n";

struct TestDirectory(std::path::PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "filament-driver-generate-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("create test directory");
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request_path(directory: &std::path::Path, name: &str, request: Value) -> std::path::PathBuf {
    let path = directory.join(name);
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({"format":"native-generate/1", "request":request}))
            .expect("encode generate request"),
    )
    .expect("write generate request");
    path
}

fn source_reference() -> Value {
    json!({
        "file":"unit.native",
        "authority":"agent-ix",
        "identity":"qsl4100:generate-route",
        "document":"GenerateRoute",
        "formal_revision":1
    })
}

fn generate(
    path: &std::path::Path,
    registry: &filament_driver::AdmittedRegistry,
) -> command::GenerateResult {
    generate_to(path, registry, None)
}

fn generate_to(
    path: &std::path::Path,
    registry: &filament_driver::AdmittedRegistry,
    output: Option<&std::path::Path>,
) -> command::GenerateResult {
    let mut executor = GenerateDriver::new(registry, &CommandLimits::generate());
    command::generate_from_path(
        path,
        output,
        &mut executor,
        &CommandLimits::generate(),
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect("generate request completes as an outcome")
}

/// Compile `UNIT` into the strict checked-package handoff the generate
/// FR-834-AC-6: the unsupported item's diagnostic carries code `unsupported_projection`, cause
/// `unsupported-requested-capability`, and names the requested kind, the selected backend (null
/// when none was selected or named) and the requested target.
fn assert_ac6_diagnostic(item: &Value, kind: &str, backend: Option<&str>, target: &str) {
    let diagnostic = &item["diagnostics"][0];
    assert_eq!(diagnostic["code"], "unsupported_projection", "{item}");
    assert_eq!(
        diagnostic["cause"], "unsupported-requested-capability",
        "{item}"
    );
    assert_eq!(diagnostic["details"]["kind"], kind, "{item}");
    assert_eq!(
        diagnostic["details"]["backend"],
        backend.map_or(Value::Null, |backend| json!(backend)),
        "{item}"
    );
    assert_eq!(diagnostic["details"]["target"], target, "{item}");
}

/// package route reads, then remove the source so a hidden recompile fails.
fn compile_handoff(directory: &std::path::Path) {
    compile_monitor_handoff(
        directory,
        UNIT,
        Some(json!({"events":{"kind":"event_position","sequence_authority":"events"}})),
    );
    std::fs::remove_file(directory.join("unit.native")).expect("remove source file");
}

fn compile_monitor_handoff(directory: &std::path::Path, unit: &str, clocks: Option<Value>) {
    std::fs::write(directory.join("unit.native"), unit).expect("write source unit");
    let mut compile_request = json!({"format":"native-compile/1","request":{
        "models":[],
        "program":{"source":source_reference()},
        "handoff":{"directory":"handoff","package_name":"qsl4100:generate-route",
            "native_join":{"storage":16777216_u64}}
    }});
    if let Some(clocks) = clocks {
        compile_request["request"]["clocks"] = clocks;
    }
    let compile_path = directory.join("compile.json");
    std::fs::write(&compile_path, serde_json::to_vec(&compile_request).unwrap())
        .expect("write compile request");
    command::compile(&command::CompileRequest::new(&compile_path))
        .expect("source compiles to strict handoff");
}

struct AotHandoffProbe<'a> {
    driver: GenerateDriver<'a>,
    original_package: Vec<u8>,
    selected: bool,
}

impl command::GenerateExecutor for AotHandoffProbe<'_> {
    type Prepared = GeneratePreparedState;

    fn prepare(
        &mut self,
        inputs: &mut command::GenerateAdmittedInputs,
        requested: &[command::GenerateRequestItem],
        cancel: &Cancel,
    ) -> command::GeneratePreparation<Self::Prepared> {
        use filament_contract_model::{NativeJoinLocus, NativeJoinLocusSource};
        use fsl_package_read::input_preparation::InputPreparation;

        let handoff = inputs.package_mut().expect("strict package-only input");
        let owner = units::RequestOwner::generous();
        let input = AdmittedAotFunction::select(handoff, "Measure", &owner.bounds, &owner.storage)
            .expect("select the checked non-Boolean function");
        assert_eq!(
            input.package.canonical_bytes(),
            Some(self.original_package.as_slice())
        );
        assert!(std::ptr::eq(input.handoff(), handoff));
        let mut preparation = InputPreparation::new(
            &owner.bounds,
            &owner.storage,
            NativeJoinLocus {
                source: NativeJoinLocusSource::Package,
                form: "driver-aot-handoff",
            },
        );
        let projected = input
            .package
            .project_value_function_in_world(
                &input.function,
                &input.occurrence,
                &input.world,
                &mut preparation,
            )
            .expect("prepare with the original witness authority")
            .expect("admitted body");
        assert_eq!(
            projected
                .selected_function()
                .expect("selected function")
                .node,
            input.occurrence.node()
        );
        assert!(
            matches!(AdmittedAotFunction::select(handoff, "Absent", &owner.bounds, &owner.storage),
            Err(AotInputRefusal::UnknownFunction(name)) if name == "Absent")
        );
        self.selected = true;
        self.driver.prepare(inputs, requested, cancel)
    }

    fn generate_item(
        &mut self,
        prepared: &mut Self::Prepared,
        index: usize,
        item: &command::GenerateRequestItem,
        backend: &str,
        claim: &command::GenerateClaimContext,
    ) -> command::GenerateExecution {
        self.driver
            .generate_item(prepared, index, item, backend, claim)
    }
}

#[test]
#[trace("FSpec-FR-834-AC-32", "FR-1059-AC-9")]
fn native_aot_input_uses_the_original_checked_package_and_witnesses() {
    let directory = tempfile::tempdir().expect("fixture directory");
    compile_monitor_handoff(
        directory.path(),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         function Measure using v(n: Int[0, 9]): Int[1, 10] pure { n + 1 }",
        None,
    );
    std::fs::remove_file(directory.path().join("unit.native")).expect("remove source");
    let mut document = package_request("aot-crate", None);
    document["request"]["items"][0]["claim"] = json!("Measure");
    document["request"]["items"][0]["kind"] = json!("value-validity");
    let path = request_path(directory.path(), "generate.json", document);
    let registry = build_registry(&[]).expect("unregistered AOT");
    let limits = CommandLimits::generate();
    let mut probe = AotHandoffProbe {
        driver: GenerateDriver::new(&registry, &limits),
        original_package: std::fs::read(directory.path().join("handoff/checked-package.json"))
            .expect("exact admitted E5 bytes"),
        selected: false,
    };
    let result = command::generate_from_path(
        &path,
        None,
        &mut probe,
        &limits,
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect("checked package generates a typed disposition");
    assert!(probe.selected);
    assert!(result.outcome.items()[0]["artifacts"]
        .as_array()
        .unwrap()
        .is_empty());
}

fn package_request(target: &str, backend: Option<&str>) -> Value {
    let mut item = json!({
        "claim":"Unused",
        "kind":"temporal-satisfaction",
        "target":target
    });
    if let Some(backend) = backend {
        item["backend"] = json!(backend);
    }
    let mut request = json!({
        "models":[],
        "package":{"directory":"handoff"},
        "items":[item]
    });
    if target == "proof-harness" {
        request["kani"] = json!({
            "memory_bytes":1048576,
            "wall_clock_ms":0,
            "subject_path":"crate::subject",
            "unwind":1
        });
    }
    request
}

#[trace("FSpec-FR-834-AC-6", "FSpec-FR-834-AC-14")]
#[test]
fn a_temporal_clause_under_the_scalar_claim_form_settles_unsupported_without_artifacts() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let linked = kani_registry();
    let registry = linked.registry();
    let admitted = fsl_command::checked_handoff::compile(&directory.path().join("handoff"))
        .expect("the emitted handoff strictly reads back");
    let owner = units::RequestOwner::generous();
    let claim = command::GeneratePackageRequirementRows::new(
        admitted.admitted(),
        &owner.bounds,
        &owner.storage,
    )
    .claim_context("Unused")
    .expect("the requested claim resolves in the selected package");
    let expected_node = bounded_node_text(claim.occurrence().node());

    let path = request_path(
        directory.path(),
        "package-generate.json",
        package_request("proof-harness", Some("kani")),
    );
    let output = directory.path().join("out");
    let result = generate_to(&path, registry, Some(&output));
    let item = &result.outcome.items()[0];
    assert_eq!(result.exit_code, 21, "{item}");
    // FR-834-AC-14: `--output` writes an empty directory when every item is unsupported.
    assert!(output.is_dir(), "{item}");
    assert_eq!(std::fs::read_dir(&output).expect("read output").count(), 0);
    assert_ac6_diagnostic(item, "temporal-satisfaction", Some("kani"), "proof-harness");
    assert_eq!(item["request_index"], 0);
    assert_eq!(item["target"], "proof-harness");
    assert_eq!(item["result"], "unsupported", "{item}");
    assert!(item["artifacts"].as_array().unwrap().is_empty());
    assert!(result.outcome.artifacts().is_empty());
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert_eq!(occurrence["node"], expected_node, "{item}");
    assert_eq!(occurrence["role"], "claim");
    // FND-010: the clause node is a `temporal_clause`, not an `expression`, so
    // it never takes the value-clause form and stays under the scalar form's
    // `NoFiniteEncoding{temporal}` refusal. The wire diagnostic carries no
    // refusal detail, so the node tag is what this test can assert.
    assert!(
        expected_node.contains("[\"temporal\",\"temporal_clause\","),
        "{expected_node}"
    );
}

#[trace("FSpec-FR-834-AC-6")]
#[test]
fn selected_backend_without_a_generator_for_target_settles_unsupported_without_artifacts() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let request = request_path(
        directory.path(),
        "unsupported-generate.json",
        package_request("aot-crate", Some("kani")),
    );
    let linked = kani_registry();
    let result = generate(&request, linked.registry());

    assert_eq!(result.exit_code, 21);
    let item = &result.outcome.items()[0];
    assert_eq!(item["target"], "aot-crate");
    assert_eq!(item["result"], "unsupported");
    assert_ac6_diagnostic(item, "temporal-satisfaction", Some("kani"), "aot-crate");
    assert!(item["artifacts"].as_array().unwrap().is_empty());
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert!(occurrence["node"]
        .as_str()
        .is_some_and(|node| !node.is_empty()));
    assert_eq!(occurrence["role"], "claim");
    assert_eq!(occurrence["ordinal"], 0);
}

#[trace("FSpec-FR-834-AC-6")]
#[test]
fn empty_candidate_settlement_retains_the_authenticated_claim_occurrence() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let path = request_path(
        directory.path(),
        "empty-candidates.json",
        package_request("proof-harness", None),
    );
    let registry = build_registry(&[]).expect("empty admitted provider registry");

    let result = generate(&path, &registry);
    assert_eq!(result.exit_code, 21);
    let item = &result.outcome.items()[0];
    assert_eq!(item["result"], "unsupported");
    assert_ac6_diagnostic(item, "temporal-satisfaction", None, "proof-harness");
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert!(occurrence["node"]
        .as_str()
        .is_some_and(|node| !node.is_empty()));
    assert_eq!(occurrence["role"], "claim");
    assert_eq!(occurrence["ordinal"], 0);
}

/// The claim occurrence of `Unused` in the handoff at `directory`, as the
/// AC-6 diagnostic locus and an AC-1 source map spell it.
fn unused_claim_locus(directory: &std::path::Path) -> String {
    let admitted = fsl_command::checked_handoff::compile(&directory.join("handoff"))
        .expect("the emitted handoff strictly reads back");
    let owner = units::RequestOwner::generous();
    let rows = command::GeneratePackageRequirementRows::new(
        admitted.admitted(),
        &owner.bounds,
        &owner.storage,
    )
    .claim_context("Unused")
    .expect("the requested claim resolves in the selected package");
    let occurrence = rows.occurrence();
    bounded_occurrence_text(occurrence)
}

fn bounded_node_text(node: &NodeKey) -> String {
    let owner = units::RequestOwner::generous();
    fsl_foundation::node_wire::node_key_to_json(node, &owner.bounds, &owner.storage)
        .expect("the fixture node fits its owner")
        .to_string()
}

fn bounded_occurrence_text(occurrence: &fsl_replay::OccurrenceKey) -> String {
    json!({
        "node": bounded_node_text(occurrence.node()),
        "role": occurrence.origin().role().as_str(),
        "ordinal": occurrence.origin().ordinal(),
    })
    .to_string()
}

/// FR-834-AC-6 for target `runtime-monitor`: the item settles unsupported,
/// exit 21, located at the claim's checked node, with no artifact, an empty
/// output directory and no requirement id in its message.
fn assert_runtime_monitor_refusal(
    result: &command::GenerateResult,
    output: &std::path::Path,
    backend: Option<&str>,
    locus: &str,
) {
    let item = &result.outcome.items()[0];
    assert_eq!(result.exit_code, 21, "{item}");
    assert_eq!(item["result"], "unsupported", "{item}");
    assert_eq!(item["target"], "runtime-monitor", "{item}");
    assert_ac6_diagnostic(item, "temporal-satisfaction", backend, "runtime-monitor");
    let diagnostic = &item["diagnostics"][0];
    assert_eq!(
        diagnostic["locus"],
        json!({"kind": "occurrence", "occurrence": locus}),
        "{item}"
    );
    let message = diagnostic["message"].as_str().expect("diagnostic message");
    assert!(
        !message.match_indices("FR-").any(|(at, _)| message[at + 3..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_digit())),
        "{message}"
    );
    assert!(item["artifacts"].as_array().unwrap().is_empty(), "{item}");
    assert!(result.outcome.artifacts().is_empty());
    assert!(output.is_dir(), "{item}");
    assert_eq!(std::fs::read_dir(output).expect("read output").count(), 0);
}

/// A windowed clause is refused by the built-in generator with an empty registry.
#[trace("FSpec-FR-834-AC-6", "FSpec-FR-834-AC-14")]
#[test]
fn runtime_monitor_with_empty_registry_names_the_unsupported_window() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let locus = unused_claim_locus(directory.path());
    let path = request_path(
        directory.path(),
        "monitor-empty-candidates.json",
        package_request("runtime-monitor", None),
    );
    let registry = build_registry(&[]).expect("empty admitted provider registry");
    let output = directory.path().join("out");
    let result = generate_to(&path, &registry, Some(&output));
    assert_runtime_monitor_refusal(&result, &output, Some("runtime-monitor"), &locus);
    assert!(result.outcome.items()[0]["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("temporal window"));
}

/// An explicit proof backend is a refusal at the runtime-monitor item member.
#[trace("FSpec-FR-834-AC-28", "FR-033-AC-1")]
#[test]
fn runtime_monitor_refuses_an_explicit_backend() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let path = request_path(
        directory.path(),
        "monitor-selected-backend.json",
        package_request("runtime-monitor", Some("kani")),
    );
    let linked = kani_registry();
    let output = directory.path().join("out");
    let result = generate_to(&path, linked.registry(), Some(&output));
    let item = &result.outcome.items()[0];
    assert_eq!(result.exit_code, 20, "{item}");
    assert_eq!(item["result"], "invalid-request", "{item}");
    assert_eq!(
        item["diagnostics"][0]["locus"]["pointer"], "/items/0/backend",
        "{item}"
    );
    assert!(item["artifacts"].as_array().unwrap().is_empty(), "{item}");
}

/// A compatible process provider does not serve a built-in monitor target.
#[trace("FSpec-FR-834-AC-6", "FSpec-FR-834-AC-14")]
#[test]
fn runtime_monitor_uses_the_builtin_with_an_eligible_process_provider() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let locus = unused_claim_locus(directory.path());
    let path = request_path(
        directory.path(),
        "monitor-unnamed-backend.json",
        package_request("runtime-monitor", None),
    );
    let linked = temporal_registry(
        "agent-ix/provider/monitor",
        fsl_route::ProviderOrigin::Process,
    );
    let output = directory.path().join("out");
    let result = generate_to(&path, linked.registry(), Some(&output));
    assert_runtime_monitor_refusal(&result, &output, Some("runtime-monitor"), &locus);
}

const MONITOR_UNIT: &str = r#"language "ix:native" edition "1-draft";
profile inf = "filament.temporal.infinite-trace/v1";
enum Mode { IDLE, RUN }
record Reading { rpm: Int[0, 65535]; offset: Int[-3, 3]; brake: Boolean; operating: Mode; gen: Boolean; }
temporal BrakeAt18 using inf over (r: Reading) clock "readings" on origin {
    always holds((r.rpm + r.offset >= 18 and r.operating = Mode::RUN and r.gen) implies r.brake)
}
"#;

#[trace("FSpec-FR-834-AC-28", "FSpec-FR-834-AC-29", "FSpec-FR-834-AC-30")]
#[trace("FR-033-AC-1", "FR-033-AC-2", "FR-033-AC-3")]
#[test]
fn runtime_monitor_emits_the_same_working_module_from_source_and_handoff() {
    use sha2::{Digest, Sha256};
    const ARTIFACT_FILE: &str = "item-000000/artifact-000000";

    let directory = TestDirectory::new();
    let root = directory.path();
    compile_monitor_handoff(root, MONITOR_UNIT, None);
    let selected =
        json!([{"claim":"BrakeAt18","kind":"temporal-satisfaction","target":"runtime-monitor"}]);
    let source = request_path(
        root,
        "monitor-source.json",
        json!({
            "models":[], "program":{"source":source_reference()}, "items":selected,
        }),
    );
    let handoff = request_path(
        root,
        "monitor-handoff.json",
        json!({
            "models":[], "package":{"directory":"handoff"}, "items":selected,
        }),
    );
    let empty = build_registry(&[]).expect("empty admitted provider registry");
    let source_output = root.join("source-out");
    let first = generate_to(&source, &empty, Some(&source_output));
    let repeated = generate(&source, &empty);
    std::fs::remove_file(root.join("unit.native")).expect("the handoff admits its own source");
    let package_output = root.join("package-out");
    let packaged = generate_to(&handoff, &empty, Some(&package_output));
    for result in [&first, &repeated, &packaged] {
        assert_eq!(
            result.exit_code,
            0,
            "{}",
            result.outcome.items()[0]["diagnostics"][0]["message"]
        );
        let item = &result.outcome.items()[0];
        assert_eq!(item["result"], "generated", "{item}");
        assert_eq!(item["record"]["backend"], "runtime-monitor", "{item}");
        assert_eq!(item["artifacts"].as_array().unwrap().len(), 1, "{item}");
        assert_eq!(item["artifacts"][0]["kind"], "runtime-monitor", "{item}");
        assert_eq!(
            item["artifacts"][0]["source_map"].as_array().unwrap().len(),
            1,
            "{item}"
        );
    }
    let artifact = &first.outcome.items()[0]["artifacts"][0];
    assert_eq!(artifact, &repeated.outcome.items()[0]["artifacts"][0]);
    assert_eq!(artifact, &packaged.outcome.items()[0]["artifacts"][0]);
    let generated =
        std::fs::read(source_output.join(ARTIFACT_FILE)).expect("the written Rust module");
    assert_eq!(
        generated,
        std::fs::read(package_output.join(ARTIFACT_FILE)).unwrap()
    );
    let package = std::fs::read(root.join("handoff/checked-package.json")).unwrap();
    let digest = format!("{:x}", Sha256::digest(package));
    assert!(std::str::from_utf8(&generated).unwrap().contains(&digest));

    let no_std = source_output.join("no_std.rs");
    std::fs::write(
        &no_std,
        format!("#![no_std]\n#[path = {ARTIFACT_FILE:?}]\npub mod generated;\n"),
    )
    .unwrap();
    let compiled = std::process::Command::new("rustc")
        .args(["--edition=2024", "--crate-type=lib", "-D", "warnings"])
        .arg(&no_std)
        .arg("-o")
        .arg(root.join("monitor.rlib"))
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let cases = source_output.join("cases.rs");
    std::fs::write(
        &cases,
        format!("#[path = {ARTIFACT_FILE:?}]\npub mod generated;\n{MONITOR_CASES}"),
    )
    .unwrap();
    let binary = root.join("monitor-cases");
    let compiled = std::process::Command::new("rustc")
        .args(["--edition=2024", "-D", "warnings"])
        .arg(&cases)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let checked = std::process::Command::new(binary).output().unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

const MONITOR_CASES: &str = r#"
use generated::{Mode, Monitor, Reading, Verdict};

fn main() {
    let mut monitor = Monitor::new();
    let mut position = 0;
    for rpm in [0, 17, 18, 19, 65535] {
        for offset in [-3, 0, 3] {
            for brake in [false, true] {
                for mode in [Mode::IDLE, Mode::RUN] {
                    let expected = if i32::from(rpm) + i32::from(offset) >= 18
                        && mode == Mode::RUN && !brake
                    {
                        Verdict::Breach { position }
                    } else {
                        Verdict::Ok
                    };
                    assert_eq!(monitor.observe(&Reading { rpm, offset, brake, operating: mode, r#gen: true }), expected);
                    position += 1;
                }
            }
        }
    }
    assert_eq!(monitor.observe(&Reading { rpm: 18, offset: 4, brake: false, operating: Mode::RUN, r#gen: true }),
        Verdict::Refused);
    assert_eq!(monitor.observe(&Reading { rpm: 18, offset: 0, brake: false, operating: Mode::RUN, r#gen: true }),
        Verdict::Breach { position });
    assert_eq!(monitor.observe(&Reading { rpm: 18, offset: 0, brake: false, operating: Mode::RUN, r#gen: false }),
        Verdict::Ok);
}
"#;

#[trace("FSpec-FR-834-AC-28", "FR-033-AC-1")]
#[test]
fn builtin_monitor_and_an_explicit_backend_refusal_preserve_sibling_selection() {
    let directory = TestDirectory::new();
    let root = directory.path();
    let (header, monitor) = MONITOR_UNIT.split_once("enum Mode").unwrap();
    let (types, rule) = monitor.split_once("temporal BrakeAt18").unwrap();
    let (_, windowed) = UNIT.split_once("record Sample").unwrap();
    std::fs::write(
        root.join("unit.native"),
        format!(
            "{header}profile ep = \"filament.temporal.event-position.false-extension/v1\";\n\
             enum Mode{types}\nrecord Sample{windowed}\ntemporal BrakeAt18{rule}"
        ),
    )
    .unwrap();
    let request = request_path(
        root,
        "mixed.json",
        json!({
            "models":[], "program":{"source":source_reference()},
            "clocks":{"events":{"kind":"event_position","sequence_authority":"events"}},
            "items":[
                {"claim":"BrakeAt18","kind":"temporal-satisfaction","target":"runtime-monitor"},
                {"claim":"Unused","kind":"temporal-satisfaction","target":"aot-crate"},
                {"claim":"BrakeAt18","kind":"temporal-satisfaction","target":"runtime-monitor","backend":"agent-ix/provider/first"}
            ]
        }),
    );
    let origin = fsl_route::ProviderOrigin::Process;
    let mut linked = temporal_registry("agent-ix/provider/first", origin);
    register_temporal_provider(&mut linked, "agent-ix/provider/second", origin);
    let result = generate(&request, linked.registry());
    let items = result.outcome.items();
    let [builtin, ordinary, invalid] = items else {
        panic!("{items:?}")
    };
    assert_eq!(builtin["result"], "generated", "{builtin}");
    assert_eq!(builtin["artifacts"][0]["request_index"], 0, "{builtin}");
    assert_eq!(ordinary["request_index"], 1, "{ordinary}");
    assert_eq!(
        ordinary["diagnostics"][0]["cause"], "ambiguous-backend",
        "{ordinary}"
    );
    assert_eq!(invalid["result"], "invalid-request", "{invalid}");
    assert_eq!(
        invalid["diagnostics"][0]["locus"]["pointer"], "/items/2/backend",
        "{invalid}"
    );
}

#[trace("FSpec-FR-834-AC-31", "FR-033-AC-4")]
#[test]
fn runtime_monitor_names_unsupported_constructs_and_preserves_the_supported_sibling() {
    const DECLARATIONS: &str = r#"
profile v = "filament.value.complete/v1";
profile e = "filament.temporal.event-position.false-extension/v1";
profile t = "filament.temporal.timed/v1";
dimension Time;
unit ms : Time = rational(1, 1);
record Small { level: Int[0, 9]; }
record Big { n: Int[0, 170141183460469231731687303715884105727]; }
function below using v(n: Int[0, 9]): Boolean pure { n < 4 }
"#;
    let cases = [
        (
            "temporal Rejected using inf over (r: Small) clock \"steps\" on origin { always eventually holds(r.level < 4) }",
            "nested temporal operators",
        ),
        (
            "temporal Rejected using inf over (r: Small) clock \"steps\" on origin { once holds(r.level < 4) }",
            "past operator",
        ),
        (
            "temporal Rejected using e over (r: Small) clock \"events\" on origin { always[0, 2] holds(r.level < 4) }",
            "temporal window",
        ),
        (
            "temporal Rejected using t over (r: Small) clock \"wall\" on origin { always holds(r.level < 4) }",
            "timed profile",
        ),
        (
            "temporal Rejected using e over (r: Small) clock \"events\" on each (q: Small) { holds(r.level < 4) }",
            "on each activation",
        ),
        (
            "temporal Rejected using inf over (r: Small) clock \"steps\" on origin { capture start: Int[0, 9] = r.level; always holds(r.level >= start) }",
            "captures",
        ),
        (
            "temporal Rejected using inf over (r: Small) clock \"steps\" on origin { always holds(below(r.level)) }",
            "helper call",
        ),
        (
            "temporal Rejected using inf over (r: Big) clock \"steps\" on origin { always holds(r.n * 2 <= 9) }",
            "overflow i128",
        ),
        (
            "temporal Rejected using inf over (c: M::ConfigVersion) clock \"model-steps\" on origin { always holds(c.versionNumber >= 0) }",
            "model-object",
        ),
    ];
    let empty = build_registry(&[]).expect("empty admitted provider registry");
    for (clause, reason) in cases {
        let directory = TestDirectory::new();
        let root = directory.path();
        let (header, monitor) = MONITOR_UNIT.split_once("enum Mode").unwrap();
        let mut payload = json!({
            "models":[], "program":{"source":source_reference()},
            "items":[
                {"claim":"Rejected","kind":"temporal-satisfaction","target":"runtime-monitor"},
                {"claim":"BrakeAt18","kind":"temporal-satisfaction","target":"runtime-monitor"}
            ]
        });
        if reason == "timed profile" {
            payload["clocks"] = json!({"wall":{"kind":"timed","unit":"ms"}});
        } else if clause.contains("clock \"events\"") {
            payload["clocks"] =
                json!({"events":{"kind":"event_position","sequence_authority":"events"}});
        }
        let mut declarations = DECLARATIONS.to_owned();
        if reason == "model-object" {
            let model = std::fs::read(dependency_fixtures::fsl_example(
                "config-version/model.semantic-ir.json",
            ))
            .unwrap();
            let document: Value = serde_json::from_slice(&model).unwrap();
            let identity = document["package"]["identity"].as_str().unwrap();
            let (profiles, declarations_and_types) =
                DECLARATIONS.split_once("dimension Time").unwrap();
            declarations = format!(
                "{profiles}model M = {identity:?};\ndimension Time{declarations_and_types}"
            );
            std::fs::write(root.join("model.json"), model).unwrap();
            payload["models"] = json!([{"format":"semantic-ir/2.0.0","source":{
                "file":"model.json", "authority":"agent-ix", "identity":"test:monitor:model",
                "document":"ConfigVersion", "formal_revision":1
            }}]);
        }
        std::fs::write(
            root.join("unit.native"),
            format!("{header}{declarations}\nenum Mode{monitor}\n{clause}\n"),
        )
        .unwrap();
        let request = request_path(root, "monitor.json", payload);
        let output = root.join("out");
        let result = generate_to(&request, &empty, Some(&output));
        let items = result.outcome.items();
        let [rejected, generated] = items else {
            panic!("{reason}: expected two items")
        };
        assert_eq!(
            result.exit_code, 21,
            "{reason}: {} / {}",
            rejected["diagnostics"][0]["message"], generated["diagnostics"][0]["message"]
        );
        assert_eq!(rejected["result"], "unsupported", "{rejected}");
        assert!(
            rejected["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{rejected}"
        );
        assert_eq!(
            rejected["diagnostics"][0]["locus"]["kind"], "occurrence",
            "{rejected}"
        );
        assert!(
            rejected["artifacts"].as_array().unwrap().is_empty(),
            "{rejected}"
        );
        assert_eq!(generated["result"], "generated", "{generated}");
        assert_eq!(generated["artifacts"][0]["request_index"], 1, "{generated}");
        let artifacts = std::fs::read_dir(output).unwrap().count();
        assert_eq!(artifacts, 1, "{items:?}");
    }
}

/// A Boolean function with a clause body, a non-Boolean function and a Boolean
/// function with a literal body.
const FUNCTIONS: &str = "language \"ix:native\" edition \"1-draft\";\n\
    profile v = \"filament.value.complete/v1\";\n\
    function Small using v(n: Int[0, 9]): Boolean pure { n <= 9 }\n\
    function negate using v(n: Int[0, 9]): Int[-9, 0] pure { 0 - n }\n\
    function Truth using v(n: Int[0, 9]): Boolean pure { true }\n";

/// The shipped registry generates a harness for the Boolean clause while
/// preserving the adjacent non-Boolean and literal-body refusals.
#[test]
#[trace(
    "FSpec-FR-834-AC-6",
    "FSpec-FR-834-AC-23",
    "FSpec-FR-834-AC-24",
    "FSpec-FR-834-AC-25"
)]
fn a_boolean_clause_generates_alongside_unsupported_function_claims() {
    let directory = tempfile::tempdir().expect("a scratch directory");
    std::fs::write(directory.path().join("unit.native"), FUNCTIONS).expect("write the unit");
    let compile = directory.path().join("compile.json");
    std::fs::write(
        &compile,
        json!({"format":"native-compile/1","request":{
            "models":[],
            "program":{"source":{"file":"unit.native","authority":"agent-ix",
                "identity":"test:claims","document":"Claims","formal_revision":1}},
            "handoff":{"directory":"handoff","package_name":"test:claims",
                "native_join":{"storage":16777216_u64}}
        }})
        .to_string(),
    )
    .expect("write the compile request");
    command::compile(&command::CompileRequest::new(&compile))
        .expect("the strict package fixture emits");
    let claims = ["Small", "negate", "Truth"];
    let items: Vec<_> = claims
        .iter()
        .map(|claim| {
            json!({"claim":claim,"kind":"value-validity","backend":"kani","target":"proof-harness"})
        })
        .collect();
    let path = request_path(
        directory.path(),
        "generate.json",
        json!({
            "models":[],
            "package":{"directory":"handoff"},
            "kani":{"memory_bytes":1048576,"wall_clock_ms":0,
                "subject_path":"crate::subject","unwind":1},
            "items":items
        }),
    );
    let linked = filament_driver::linked_set()
        .expect("the shipped providers register")
        .into_generation();
    let output = directory.path().join("out");
    let result = generate_to(&path, linked.registry(), Some(&output));

    let items = result.outcome.items();
    assert_eq!(items.len(), claims.len(), "{items:?}");
    assert_eq!(items[0]["result"], "generated", "{items:?}");
    assert!(
        items[0]["artifacts"]
            .as_array()
            .expect("generated artifacts")
            .iter()
            .any(|artifact| artifact["kind"] == "proof-harness"),
        "{items:?}"
    );
    for (item, claim) in items.iter().zip(claims).skip(1) {
        assert_eq!(item["result"], "unsupported", "{claim}: {item}");
        assert_ac6_diagnostic(item, "value-validity", Some("kani"), "proof-harness");
        assert!(item["artifacts"].as_array().unwrap().is_empty(), "{item}");
    }
    assert_eq!(result.exit_code, 21, "{items:?}");
    assert!(output.join("item-000000").is_dir(), "{items:?}");
    assert!(!output.join("item-000001").exists(), "{items:?}");
    assert!(!output.join("item-000002").exists(), "{items:?}");
}
