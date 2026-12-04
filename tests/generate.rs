// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end coverage for the native-generate driver handoff routes.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "fixture and assertion failures are the test report"
)]

use std::sync::Arc;

use filament_driver::{build_linked_providers, build_registry, GenerateDriver, ProviderManifest};
use filament_exact::Cancel;
use fsl_command::command::{self, CommandLimits, RunLimits};
use ix_trace_rs::trace;
use serde_json::{json, Value};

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

/// A linked Kani descriptor that advertises temporal satisfaction. FSL
/// requires a `fairness_kinds` member for that kind, which the manifest-only
/// registry constructor cannot carry, so the descriptor is built directly.
fn kani_registry() -> filament_driver::LinkedProviders<'static> {
    let fairness = [
        fsl_route::FairnessLabel::Text("weak"),
        fsl_route::FairnessLabel::Text("strong"),
    ];
    let domains = ["integer"];
    let descriptor = fsl_route::descriptor_from_manifest(
        fsl_route::Candidate::new(fsl_foundation::BackendId::new("kani")),
        fsl_route::ProviderOrigin::Linked,
        [(Some("temporal-satisfaction"), Some("bounded"))],
        fsl_route::ManifestMembers {
            domains: Some(&domains),
            fairness_kinds: Some(fsl_route::FairnessKindsMember::List(&fairness)),
            ..fsl_route::ManifestMembers::default()
        },
    )
    .expect("FSL admits the linked Kani temporal descriptor");
    let wire = serde_json::to_vec(&json!({
        "backend":"kani",
        "advertises":[{"kind":"temporal-satisfaction","mode":"bounded"}],
        "domains":["integer"],
        "fairness_kinds":["weak","strong"],
        "tool":{"name":"filament-driver","version":env!("CARGO_PKG_VERSION")}
    }))
    .expect("encode the linked Kani descriptor");
    let manifest = ProviderManifest {
        identity: "kani".to_owned(),
        advertises: vec![(
            Some("temporal-satisfaction".to_owned()),
            Some("bounded".to_owned()),
        )],
        domains: Some(vec!["integer".to_owned()]),
        bounds: None,
        wire: Some(Arc::<[u8]>::from(wire)),
    };
    let mut linked = build_linked_providers(&[]).expect("empty linked provider set");
    linked
        .register_admitted([(descriptor, manifest)])
        .expect("the linked Kani descriptor is admitted");
    linked
}

fn generate(
    path: &std::path::Path,
    registry: &filament_driver::AdmittedRegistry,
) -> command::GenerateResult {
    let mut executor = GenerateDriver::new(registry);
    command::generate_from_path(
        path,
        None,
        &mut executor,
        &CommandLimits::generate(),
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect("generate request completes as an outcome")
}

/// Compile `UNIT` into the strict checked-package handoff the generate
/// package route reads, then remove the source so a hidden recompile fails.
fn compile_handoff(directory: &std::path::Path) {
    std::fs::write(directory.join("unit.native"), UNIT).expect("write source unit");
    let compile_request = json!({"format":"native-compile/1","request":{
        "models":[],
        "program":{"source":source_reference()},
        "clocks":{"events":{"kind":"event_position","sequence_authority":"events"}},
        "handoff":{"directory":"handoff","package_name":"qsl4100:generate-route",
            "native_join":{"work_units":1099511627776_u64,"storage":16777216_u64}}
    }});
    let compile_path = directory.join("compile.json");
    std::fs::write(&compile_path, serde_json::to_vec(&compile_request).unwrap())
        .expect("write compile request");
    command::compile(&compile_path).expect("source compiles to strict handoff");
    std::fs::remove_file(directory.join("unit.native")).expect("remove source file");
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

fn decoded_base64_len(encoded: &str) -> usize {
    let padding = encoded.chars().rev().take_while(|ch| *ch == '=').count();
    encoded.len() / 4 * 3 - padding
}

#[trace("FSpec-FR-834-AC-1", "FSpec-FR-834-AC-2")]
#[test]
fn package_generation_preserves_item_artifacts_and_source_map() {
    let directory = TestDirectory::new();
    compile_handoff(directory.path());
    let linked = kani_registry();
    let registry = linked.registry();
    let admitted = fsl_command::checked_handoff::compile(&directory.path().join("handoff"))
        .expect("the emitted handoff strictly reads back");
    let claim = command::GeneratePackageRequirementRows::new(admitted.admitted())
        .claim_context("Unused")
        .expect("the requested claim resolves in the selected package");
    let expected_node = claim.occurrence().node().to_string();
    let expected_occurrence = claim.occurrence().to_string();

    let path = request_path(
        directory.path(),
        "package-generate.json",
        package_request("proof-harness", Some("kani")),
    );
    let result = generate(&path, registry);
    assert_eq!(result.exit_code, 0);
    let item = &result.outcome.items()[0];
    assert_eq!(item["request_index"], 0);
    assert_eq!(item["target"], "proof-harness");
    assert_eq!(item["result"], "generated");
    assert!(result.outcome.artifacts().is_empty());
    let artifacts = item["artifacts"]
        .as_array()
        .expect("generated item carries artifacts");
    assert!(!artifacts.is_empty());
    for artifact in artifacts {
        let bytes = artifact["bytes"]
            .as_str()
            .expect("artifact bytes are base64");
        let byte_len = decoded_base64_len(bytes);
        let [source_map] = artifact["source_map"]
            .as_array()
            .expect("artifact has a source map")
            .as_slice()
        else {
            panic!("each item-owned artifact maps its full byte range once")
        };
        assert_eq!(source_map["node"], expected_node);
        assert_eq!(source_map["occurrence"], expected_occurrence);
        assert_eq!(source_map["start"], 0);
        assert_eq!(source_map["end"], byte_len);
    }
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
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert!(occurrence["node"]
        .as_str()
        .is_some_and(|node| !node.is_empty()));
    assert_eq!(occurrence["role"], "claim");
    assert_eq!(occurrence["ordinal"], 0);
}
