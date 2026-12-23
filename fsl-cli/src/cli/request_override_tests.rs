// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use filament_driver::LimitOverrides;
use fsl_foundation::Setting;
use ix_trace_rs::trace;
use std::ffi::OsString;

#[test]
#[trace("FR-003-AC-10")]
fn request_overrides_preserve_the_canonical_unified_setting_keys() {
    let overrides = LimitOverrides::parse(&[
        "s1.nodes=7".to_owned(),
        "value.integer_bits=23".to_owned(),
    ])
    .expect("FSL parses canonical stage and value settings");

    assert_eq!(
        super::request_override_maps(&overrides),
        BTreeMap::from([(Setting::S1Nodes, 7), (Setting::ValueIntegerBits, 23)])
    );
}

#[test]
#[trace("FR-003-AC-9")]
fn request_overrides_refuse_retired_accounting_settings() {
    for name in ["accounting.work_units", "accounting.value_bits"] {
        assert!(
            LimitOverrides::parse(&[name.to_owned()]).is_err(),
            "retired setting {name} must be refused"
        );
    }
}

#[test]
#[trace("FR-003-AC-10")]
fn plain_and_provider_runs_share_the_same_unified_limit_map() {
    let options = super::tests::parse_run(&[
        OsString::from("run.json"),
        OsString::from("--limit"),
        OsString::from("s1.nodes=7"),
        OsString::from("--limit"),
        OsString::from("value.integer_bits=23"),
    ])
    .expect("both route builders accept the same parsed run options");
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
    ]));
    assert_eq!(plain.overrides.limits, expected);
    assert_eq!(provider.overrides.limits, expected);
}
