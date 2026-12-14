// SPDX-License-Identifier: AGPL-3.0-or-later
//! Common complete FR-331 fixture; each defect mode changes only its own fact.

use serde_json::{json, Value};

/// Build the outcome for the requested fixture items and response mode.
pub fn outcome(backend: &str, items: &[Value], mode: &str) -> Value {
    let items = if mode == "missing-result" {
        &items[..items.len().min(1)]
    } else {
        items
    };
    let mut results: Vec<Value> = items.iter().enumerate().map(|(position, item)| {
        let result = match mode {
            "wrong-kind" | "wrong-backend" | "unrouted" | "out-of-range" | "maximum-unrouted" | "missing-result" | "malformed-proof" | "supported-without-result" => "proved",
            "unknown" | "undecided" => "inconclusive",
            other => other,
        };
        let mut entry = json!({"request_index":item["request_index"], "backend":backend, "kind":item["kind"], "result":result});
        match result {
            "proved" => {
                entry["basis"] = json!({"type":"exhaustive"});
                entry["certification"] = json!("trusted");
            }
            "refuted" => entry["counterexample"] = json!(position),
            "inconclusive" => entry["cause"] = json!({"type":"solver-inconclusive"}),
            _ => {}
        }
        entry
    }).collect();
    if let Some(first) = results.first_mut() {
        match mode {
            "wrong-kind" => first["kind"] = json!("operation-contract"),
            "wrong-backend" => first["backend"] = json!("other/backend"),
            "malformed-proof" => {
                first
                    .as_object_mut()
                    .expect("fixture result object")
                    .remove("basis");
            }
            _ => {}
        }
    }
    if matches!(mode, "unrouted" | "out-of-range" | "maximum-unrouted") {
        let index = match mode {
            "out-of-range" => 9_007_199_254_740_992_u64,
            "maximum-unrouted" => 9_007_199_254_740_991,
            _ => 7,
        };
        results.push(json!({"request_index":index,"backend":backend,"kind":"operation-contract","result":"proved","basis":{"type":"exhaustive"},"certification":"trusted"}));
    }
    let dispositions: Vec<_> = results
        .iter()
        .map(|entry| json!({"request_index":entry["request_index"],"disposition":"supported"}))
        .collect();
    let accounting: Vec<_> = results
        .iter()
        .map(|entry| json!({"request_index":entry["request_index"],"settled_by":"result"}))
        .collect();
    let mut response = json!({"contract_version":"filament.backend-provider/v1", "capability_vocabulary":"filament.capability-kind/v1", "results":results,"dispositions":dispositions,"accounting":accounting,"artifacts":[],"counterexamples":[]});
    if mode == "supported-without-result" {
        response["results"]
            .as_array_mut()
            .expect("fixture results")
            .pop();
        if let Some(last) = response["accounting"]
            .as_array_mut()
            .expect("fixture accounting")
            .last_mut()
        {
            last["settled_by"] = json!("disposition");
        }
    }
    response
}
