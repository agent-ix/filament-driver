// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::BTreeMap;

use filament_driver::LimitOverrides;
use fsl_foundation::Setting;
use ix_trace_rs::trace;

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
