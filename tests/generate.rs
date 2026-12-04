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
use ix_trace_rs::trace;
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

/// A linked Kani descriptor that advertises value-validity, as the shipped
/// `fsl generate` registry does.
fn value_validity_registry() -> filament_driver::LinkedProviders<'static> {
    let domains = ["integer"];
    let descriptor = fsl_route::descriptor_from_manifest(
        fsl_route::Candidate::new(fsl_foundation::BackendId::new("kani")),
        fsl_route::ProviderOrigin::Linked,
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
/// function `Small`, and return each item's first diagnostic cause.
fn package_route_causes(claims: &[&str]) -> Vec<String> {
    let directory = tempfile::tempdir().expect("a scratch directory");
    std::fs::write(
        directory.path().join("unit.native"),
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         function Small using v(n: Int[0, 9]): Boolean pure { n <= 9 }\n",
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
                "native_join":{"work_units":1099511627776_u64,"storage":16777216_u64}}
        }})
        .to_string(),
    )
    .expect("write the compile request");
    command::compile(&compile).expect("the strict package fixture emits");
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
    let mut executor = GenerateDriver::new(linked.registry());
    let result = command::generate_from_path(
        &request,
        None,
        &mut executor,
        &CommandLimits::generate(),
        RunLimits::default(),
        &Cancel::new(),
    )
    .expect("a typed outcome");
    result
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
