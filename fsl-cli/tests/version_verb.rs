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
        .and_then(|linked| linked.registry())
        .expect("the linked set builds");
    command::version(&request, &registry)
        .expect("version writes")
        .bytes
}

fn linked_identities() -> Vec<String> {
    let registry = filament_driver::linked_set()
        .and_then(|linked| linked.registry())
        .expect("the linked set builds");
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
