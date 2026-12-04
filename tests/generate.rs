// SPDX-License-Identifier: AGPL-3.0-or-later
//! Generate-route controls that need no contract lowering. The lowering-
//! dependent controls (artifacts, source map, unsupported target, empty
//! candidates) wait on QSL-4199 and QSL-4203 and are not part of this file.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "fixture and assertion failures are the test report"
)]

use std::sync::Arc;

use filament_driver::{build_linked_providers, GenerateDriver, ProviderManifest};
use filament_exact::Cancel;
use fsl_command::command::{self, CommandLimits, GenerateRunFailure, RunLimits};
use serde_json::json;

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
        fairness_kinds: Some(vec!["weak".to_owned(), "strong".to_owned()]),
        wire: Some(Arc::<[u8]>::from(wire)),
    };
    let mut linked = build_linked_providers(&[]).expect("empty linked provider set");
    linked
        .register_admitted([(descriptor, manifest)])
        .expect("the linked Kani descriptor is admitted");
    linked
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
    let mut executor = GenerateDriver::new(linked.registry());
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
