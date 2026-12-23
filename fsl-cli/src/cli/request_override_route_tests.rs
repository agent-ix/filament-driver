// SPDX-License-Identifier: AGPL-3.0-or-later

use std::ffi::OsString;

use fsl_foundation::Setting;
use ix_trace_rs::trace;

#[test]
#[trace("FR-003-AC-10")]
fn plain_and_provider_routes_apply_every_canonical_override_identically() {
    let options = super::tests::parse_run(&[
        OsString::from("run.json"),
        OsString::from("--limit"),
        OsString::from("s1.nodes=7"),
        OsString::from("--limit"),
        OsString::from("value.integer_bits=23"),
        OsString::from("--limit"),
        OsString::from("storage.builder_bytes=8192"),
    ])
    .expect("canonical request limit operands are accepted");
    let settings = super::request_override_maps(&options.limits);
    let mut plain_negotiation = filament_driver::AnalyzeNegotiation::fsl().unwrap();
    let mut provider_negotiation = filament_driver::AnalyzeNegotiation::fsl().unwrap();

    let plain = super::commands::plain_run_request(
        &options,
        &mut plain_negotiation,
        None,
        &settings,
        filament_driver::run_engines(Vec::new()).unwrap(),
    );
    let provider = super::commands::provider_run_request(
        &options,
        &mut provider_negotiation,
        None,
        &settings,
        filament_driver::run_engines(Vec::new()).unwrap(),
        fsl_analyze::provider::ProviderOptions::default(),
    );

    let expected = Some(&std::collections::BTreeMap::from([
        (Setting::S1Nodes, 7),
        (Setting::ValueIntegerBits, 23),
        (Setting::StorageBuilderBytes, 8192),
    ]));
    assert_eq!(plain.overrides.limits, expected);
    assert_eq!(provider.overrides.limits, expected);
}
