// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end coverage for the native-generate driver handoff routes.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "fixture and assertion failures are the test report"
)]

use std::sync::Arc;

use filament_driver::{build_registry, GenerateDriver, ProviderManifest};
use filament_exact::Cancel;
use fsl_command::command::{self, CommandLimits, RunLimits};
use ix_trace_rs::trace;
use serde_json::{json, Value};

const UNIT: &str = "language \"ix:native\" edition \"1-draft\";\n\
    profile v = \"filament.value.complete/v1\";\n\
    function negate using v(x: Int[0, 9]): Int[-9, 0] pure { -x }\n";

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

fn kani_registry() -> filament_driver::AdmittedRegistry {
    let wire = serde_json::to_vec(&json!({
        "backend":"kani",
        "advertises":[{"kind":"value-validity","mode":"bounded"}],
        "domains":["integer"],
        "tool":{"name":"filament-driver","version":env!("CARGO_PKG_VERSION")}
    }))
    .expect("encode the linked Kani descriptor");
    build_registry(&[ProviderManifest {
        identity: "kani".to_owned(),
        advertises: vec![(
            Some("value-validity".to_owned()),
            Some("bounded".to_owned()),
        )],
        domains: Some(vec!["integer".to_owned()]),
        bounds: None,
        wire: Some(Arc::<[u8]>::from(wire)),
    }])
    .expect("the linked Kani descriptor is admitted")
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

fn source_request(target: &str) -> Value {
    let item = json!({
        "claim":"negate",
        "kind":"value-validity",
        "backend":"kani",
        "target":target
    });
    let mut request = json!({
        "program":{"source":source_reference()},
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
fn source_and_checked_package_generation_preserve_the_same_item_artifacts_and_map() {
    let directory = TestDirectory::new();
    std::fs::write(directory.path().join("unit.native"), UNIT).expect("write source unit");
    let registry = kani_registry();

    let source_path = request_path(
        directory.path(),
        "source-generate.json",
        source_request("proof-harness"),
    );
    let source_result = generate(&source_path, &registry);
    assert_eq!(source_result.exit_code, 0);
    let source_item = &source_result.outcome.items()[0];
    assert_eq!(source_item["request_index"], 0);
    assert_eq!(source_item["target"], "proof-harness");
    assert_eq!(source_item["result"], "generated");
    assert!(source_result.outcome.artifacts().is_empty());
    let source_artifacts = source_item["artifacts"]
        .as_array()
        .expect("generated item carries artifacts");
    assert!(!source_artifacts.is_empty());

    let compile_request = json!({"format":"native-compile/1","request":{
        "models":[],
        "program":{"source":source_reference()},
        "handoff":{"directory":"handoff","package_name":"qsl4100:generate-route",
            "native_join":{"work_units":1099511627776_u64,"storage":16777216_u64}}
    }});
    let compile_path = directory.path().join("compile.json");
    std::fs::write(&compile_path, serde_json::to_vec(&compile_request).unwrap())
        .expect("write compile request");
    command::compile(&compile_path).expect("source compiles to strict handoff");

    let admitted = fsl_command::checked_handoff::compile(&directory.path().join("handoff"))
        .expect("the emitted handoff strictly reads back");
    let claim = command::GeneratePackageRequirementRows::new(admitted.admitted())
        .claim_context("negate")
        .expect("the requested claim resolves in the selected package");
    let expected_node = claim.occurrence().node().to_string();
    let expected_occurrence = claim.occurrence().to_string();

    // The checked-package route must use the admitted handoff; deleting the
    // original source makes a hidden source recompile fail this test.
    std::fs::remove_file(directory.path().join("unit.native")).expect("remove source file");
    let package_path = request_path(
        directory.path(),
        "package-generate.json",
        json!({
            "models":[],
            "package":{"directory":"handoff"},
            "kani":{
                "memory_bytes":1048576,
                "wall_clock_ms":0,
                "subject_path":"crate::subject",
                "unwind":1
            },
            "items":[{
                "claim":"negate",
                "kind":"value-validity",
                "backend":"kani",
                "target":"proof-harness"
            }]
        }),
    );
    let package_result = generate(&package_path, &registry);
    assert_eq!(package_result.exit_code, 0);
    let package_item = &package_result.outcome.items()[0];
    assert_eq!(package_item["result"], "generated");
    assert_eq!(package_item["artifacts"], source_item["artifacts"]);

    for artifact in source_artifacts {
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
    std::fs::write(directory.path().join("unit.native"), UNIT).expect("write source unit");
    let request = request_path(
        directory.path(),
        "unsupported-generate.json",
        source_request("aot-crate"),
    );
    let result = generate(&request, &kani_registry());

    assert_eq!(result.exit_code, 21);
    let item = &result.outcome.items()[0];
    assert_eq!(item["target"], "aot-crate");
    assert_eq!(item["result"], "unsupported");
    assert!(item["artifacts"].as_array().unwrap().is_empty());
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert!(occurrence["node"]
        .as_str()
        .is_some_and(|node| !node.is_empty()));
    assert_eq!(occurrence["role"], "body");
    assert_eq!(occurrence["ordinal"], 0);
}

#[trace("FSpec-FR-834-AC-6")]
#[test]
fn empty_candidate_settlement_retains_the_authenticated_claim_occurrence() {
    let directory = TestDirectory::new();
    std::fs::write(directory.path().join("unit.native"), UNIT).expect("write source unit");
    let mut request = source_request("proof-harness");
    request["items"][0]
        .as_object_mut()
        .expect("item is an object")
        .remove("backend");
    let path = request_path(directory.path(), "empty-candidates.json", request);
    let registry = build_registry(&[]).expect("empty admitted provider registry");

    let result = generate(&path, &registry);
    assert_eq!(result.exit_code, 21);
    let item = &result.outcome.items()[0];
    assert_eq!(item["result"], "unsupported");
    let occurrence = &item["diagnostics"][0]["details"]["claim_occurrence"];
    assert!(occurrence["node"]
        .as_str()
        .is_some_and(|node| !node.is_empty()));
    assert_eq!(occurrence["role"], "body");
    assert_eq!(occurrence["ordinal"], 0);
}
