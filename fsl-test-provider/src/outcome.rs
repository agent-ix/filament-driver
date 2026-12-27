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
            "wrong-kind" | "wrong-backend" | "unrouted" | "out-of-range" | "maximum-unrouted" | "missing-result" | "malformed-proof" | "supported-without-result" | "cross-check-tool" => "proved",
            "sparse-cause-replay-parity" => "inconclusive",
            "failed-body" => "failed",
            "unknown" | "undecided" => "inconclusive",
            other if other.starts_with("cause-") => "inconclusive",
            other => other,
        };
        let mut entry = json!({"request_index":item["request_index"], "backend":backend, "kind":item["kind"], "result":result});
        match result {
            "proved" => {
                entry["basis"] = json!({"type":"exhaustive"});
                entry["certification"] = json!("trusted");
            }
            "refuted" => entry["counterexample"] = json!(position),
            "inconclusive" if !mode.starts_with("cause-") && mode != "sparse-cause-replay-parity" => {
                entry["cause"] = json!({"type":"solver-inconclusive"});
            }
            _ => {}
        }
        if mode == "declined" {
            entry["cause"] = json!({"type":"invalid-input"});
            entry["diagnostic"] = json!({
                "code":"invalid_runtime_input", "cause":"invalid-value",
                "detail":{"node":"vv.narrow", "kind":"value-validity"}
            });
        }
        if mode == "failed" || mode == "failed-body" {
            entry["diagnostic"] = json!({
                "code":"invalid_runtime_input", "cause":"invalid-value",
                "detail":{"node":"vv.narrow", "kind":"value-validity"}
            });
        }
        if mode == "sparse-cause-replay-parity" {
            entry["cause"] = json!({"type":"replay-parity"});
        }
        if let Some(cause) = mode.strip_prefix("cause-") {
            entry["cause"] = if cause == "certificate-rejected" {
                json!({"type":cause, "rule":"malformed", "at":"base"})
            } else {
                json!({"type":cause})
            };
        }
        entry
    }).collect();
    if mode == "sparse-cause-replay-parity" {
        results.remove(0);
    }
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
    let dispositions: Vec<_> = if mode == "sparse-cause-replay-parity" {
        items
            .iter()
            .enumerate()
            .map(|(position, item)| {
                json!({
                    "request_index":item["request_index"],
                    "disposition":if position == 0 {"requires-bound"} else {"supported"}
                })
            })
            .collect()
    } else {
        results
            .iter()
            .map(|entry| json!({"request_index":entry["request_index"],"disposition":"supported"}))
            .collect()
    };
    let accounting: Vec<_> = dispositions
        .iter()
        .map(|entry| json!({
            "request_index":entry["request_index"],
            "settled_by":if results.iter().any(|result| result["request_index"] == entry["request_index"]) {"result"} else {"disposition"}
        }))
        .collect();
    let mut response = json!({"contract_version":"filament.backend-provider/v1", "capability_vocabulary":"filament.capability-kind/v1", "results":results,"dispositions":dispositions,"accounting":accounting,"artifacts":[],"counterexamples":[]});
    if mode == "cross-check-tool" {
        response["accounting"][0]["cross_check_tool"] = json!({"name":"z3","version":"4.15.3"});
    }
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
