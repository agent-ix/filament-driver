// SPDX-License-Identifier: AGPL-3.0-or-later
//! `fsl version` over the one linked provider set (FR-002-AC-38 to AC-41).
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]

use std::process::{Command, Output};

use fsl_command::command::{self, VersionRequest};
use ix_trace_rs::trace;

const FSL: &str = env!("CARGO_BIN_EXE_fsl");

fn fsl(arguments: &[&str]) -> Output {
    Command::new(FSL).args(arguments).output().expect("run fsl")
}

/// FSL's `version` operation over the registry of `linked_set()`.
fn expected(format: Option<&str>, kind: Option<&str>) -> Vec<u8> {
    let request = VersionRequest::from_wire(format, kind).expect("a valid request");
    let registry = filament_driver::linked_set()
        .expect("the linked set builds")
        .registry()
        .expect("the linked registry builds");
    command::version(&request, &registry)
        .expect("version writes")
        .bytes
}

fn linked_identities() -> Vec<String> {
    let registry = filament_driver::linked_set()
        .expect("the linked set builds")
        .registry()
        .expect("the linked registry builds");
    let mut identities: Vec<String> = registry
        .descriptors()
        .filter(|descriptor| descriptor.origin() == fsl_route::ProviderOrigin::Linked)
        .map(|descriptor| descriptor.id().as_str().to_owned())
        .collect();
    identities.sort();
    identities
}

/// `version --format json` is FSL's op over `linked_set()`, byte for byte, and
/// its consumers are exactly the linked set; text is the default form.
#[test]
#[trace("FR-002-AC-38", "FSpec-FR-560-AC-1", "FSpec-FR-301-AC-5")]
fn version_lists_exactly_the_linked_set() {
    let first = fsl(&["version", "--format", "json"]);
    let second = fsl(&["version", "--format", "json"]);
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(first.stdout, expected(Some("json"), None));
    assert!(first.stderr.is_empty());

    let document: serde_json::Value = serde_json::from_slice(&first.stdout).expect("json");
    let backends: Vec<String> = document["consumers"]
        .as_array()
        .expect("consumers")
        .iter()
        .map(|consumer| consumer["backend"].as_str().expect("backend").to_owned())
        .collect();
    assert_eq!(backends, linked_identities());
    for provider in ["kani", "fsl-hybrid-reference"] {
        assert!(
            backends.iter().any(|backend| backend == provider),
            "{provider}"
        );
    }

    let text = fsl(&["version"]);
    assert_eq!(text.status.code(), Some(0));
    assert_eq!(text.stdout, expected(None, None));
}

/// `--kind profiles` writes only `format`, `application` and `profiles`.
#[test]
#[trace("FR-002-AC-38", "FSpec-FR-560-AC-3")]
fn kind_selects_one_list() {
    let output = fsl(&["version", "--kind", "profiles", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, expected(Some("json"), Some("profiles")));
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    let mut members: Vec<&str> = document
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["application", "format", "profiles"]);
}

/// An unknown list or format refuses on stderr with empty stdout, exit 20.
#[test]
#[trace("FR-002-AC-39", "FSpec-FR-560-AC-3")]
fn an_unknown_list_or_format_refuses() {
    for (arguments, named) in [
        (vec!["version", "--kind", "widgets"], "widgets"),
        (vec!["version", "--format", "yaml"], "yaml"),
    ] {
        let output = fsl(&arguments);
        assert_eq!(output.status.code(), Some(20), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let stderr = String::from_utf8(output.stderr).expect("utf-8");
        assert!(stderr.contains(named), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        if named == "widgets" {
            for list in ["editions", "profiles", "families", "features", "consumers"] {
                assert!(stderr.contains(list), "{stderr}");
            }
        }
    }
}

/// A listing is a descriptor, not an availability claim: with no
/// `cargo-kani` on the path, `kani` is still listed.
#[test]
#[trace("FR-002-AC-41")]
fn kani_is_listed_when_cargo_kani_is_missing() {
    let empty = std::env::temp_dir().join("fsl-version-verb-empty-path");
    std::fs::create_dir_all(&empty).expect("empty directory");
    let output = Command::new(FSL)
        .args(["version", "--kind", "consumers", "--format", "json"])
        .env("PATH", &empty)
        .output()
        .expect("run fsl");
    assert_eq!(output.status.code(), Some(0));
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert!(document["consumers"]
        .as_array()
        .expect("consumers")
        .iter()
        .any(|consumer| consumer["backend"] == "kani"));
}

/// Every other refusal path of `version` also writes one stderr line, nothing
/// to stdout, and exits 20: an unknown option, an operand, a repeated
/// `--kind`, a missing value and `--color`.
#[test]
#[trace("FR-002-AC-39")]
fn every_version_refusal_is_one_stderr_line() {
    for arguments in [
        vec!["version", "--bogus"],
        vec!["version", "--color", "always"],
        vec!["version", "extra"],
        vec!["version", "--kind", "profiles", "--kind", "features"],
        vec!["version", "--kind"],
        vec!["version", "--format"],
    ] {
        let output = fsl(&arguments);
        assert_eq!(output.status.code(), Some(20), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let stderr = String::from_utf8(output.stderr).expect("utf-8");
        assert_eq!(stderr.lines().count(), 1, "{arguments:?}: {stderr}");
    }
}

/// With `cargo-kani` absent, `generate` for the kani target reports the
/// engine unavailable while `version` lists it: availability is decided by the
/// operation that uses the provider.
#[test]
#[trace("FR-002-AC-41")]
fn generate_reports_kani_unavailable_under_the_path_version_lists_it() {
    let directory = tempfile::tempdir().expect("scratch directory");
    std::fs::write(
        directory.path().join("unit.native"),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         function Small using v(n: Int[0, 9]): Boolean pure { n <= 9 }\n",
    )
    .expect("write the unit");
    let source = serde_json::json!({"file": "unit.native", "authority": "agent-ix",
        "identity": "test:claims", "document": "Claims", "formal_revision": 1});
    std::fs::write(
        directory.path().join("compile.json"),
        serde_json::json!({"format": "native-compile/1", "request": {
            "models": [], "program": {"source": source},
            "handoff": {"directory": "handoff", "package_name": "test:claims",
                "native_join": {"work_units": 1_099_511_627_776_u64, "storage": 16_777_216_u64}}
        }})
        .to_string(),
    )
    .expect("write the compile request");
    std::fs::write(
        directory.path().join("generate.json"),
        serde_json::json!({"format": "native-generate/1", "request": {
            "models": [], "package": {"directory": "handoff"},
            "kani": {"memory_bytes": 1_048_576, "wall_clock_ms": 0,
                "subject_path": "crate::subject", "unwind": 1},
            "items": [{"claim": "Small", "kind": "value-validity", "backend": "kani",
                "target": "proof-harness"}]
        }})
        .to_string(),
    )
    .expect("write the generate request");
    let empty = directory.path().join("empty-path");
    std::fs::create_dir(&empty).expect("empty path directory");
    let run = |arguments: &[&str]| {
        Command::new(FSL)
            .args(arguments)
            .current_dir(directory.path())
            .env("PATH", &empty)
            .output()
            .expect("run fsl")
    };
    let compiled = run(&["compile", "compile.json"]);
    assert_eq!(compiled.status.code(), Some(0), "{compiled:?}");
    let generated = run(&["generate", "generate.json", "--format", "json"]);
    let document: serde_json::Value =
        serde_json::from_slice(&generated.stdout).expect("generate document");
    assert_ne!(generated.status.code(), Some(0), "{document}");
    let item = &document["items"][0];
    assert_ne!(item["result"], "generated", "{document}");
    assert!(document.to_string().contains("kani"), "{document}");
    let listed = run(&["version", "--kind", "consumers", "--format", "json"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("\"kani\""));
}
