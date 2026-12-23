// SPDX-License-Identifier: AGPL-3.0-or-later

use filament_exact::ValueLimits;
use ix_trace_rs::trace;

use super::decode::value_limits;

#[test]
#[trace("FR-026-AC-6")]
fn replay_value_limit_reader_retains_each_nondefault_counter() {
    let wire = serde_json::json!({
        "integer_bits": "17",
        "decimal_digits": "19",
        "scale_expansion": "23",
        "text_input_bytes": "29",
        "text_scalars": "31",
        "normalized_scalars": "37",
        "unit_edges": "41",
        "value_occurrences": "43"
    });

    assert_eq!(
        value_limits(&wire, "/envelope/value_limits").expect("valid value limits"),
        ValueLimits {
            integer_bits: 17,
            decimal_digits: 19,
            scale_expansion: 23,
            text_input_bytes: 29,
            text_scalars: 31,
            normalized_scalars: 37,
            unit_edges: 41,
            value_occurrences: 43,
        }
    );
}
