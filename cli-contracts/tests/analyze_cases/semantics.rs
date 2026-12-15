// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use base64::Engine as _;
use ix_trace_rs::trace;

/// Trace: FR-022-AC-1; FR-022-AC-2; FR-022-AC-8
/// FSL FR-621-AC-8: a refuted required item leaves an aggregate proof gap.
#[trace("FSL-FR-120-AC-40", "FSpec-FR-181-AC-21")]
#[test]
fn a_reachable_full_queue_refutes_never_full_but_proves_capacity() -> Result<(), ContractError> {
    let (case, _) = setup()?;
    let output = case.run(&["analyze", "data/request.json", "--format", "json"])?;
    let value = document(&output, 10, "violation");
    assert_eq!(
        value["aggregate"],
        json!({"status":"incomplete","gaps":[{"reason":"not-proved","request_index":1,"result":"refuted"}]})
    );
    assert_eq!(value["last_stage"], "S8");
    assert_eq!(value["items"].as_array().unwrap().len(), 2);
    let proved = &value["items"][0];
    proof(&case, proved)?;
    let refuted = &value["items"][1];
    assert_eq!(refuted["claim_name"], "NeverFull");
    assert_eq!(refuted["request_index"], 1);
    assert_eq!(refuted["record"]["result"], "refuted");
    assert_eq!(refuted["record"]["backend"], "en-1");
    assert_eq!(refuted["record"]["settled_by"], "result");
    assert_eq!(
        refuted["replay"],
        json!({"reproduced":true,"target":{"state_clause":"NeverFull"}})
    );
    let counterexample = &refuted["counterexample"];
    assert_eq!(counterexample["trace"], "model");
    assert_eq!(counterexample["trace_position"], 2);
    // FSpec FR-181-AC-21 writes a typed reference's identity as lowercase
    // UTF-8 hex, including the counterexample's selected over-binding.
    assert_eq!(
        counterexample["over_binding"]["identity"],
        "71756575652d65617374"
    );
    let steps = counterexample["prefix"].as_array().expect("witness steps");
    assert_eq!(steps.len(), 2);
    for (step, expected) in steps.iter().zip(["1", "2"]) {
        // FSL FR-120-AC-40 writes the declaration's node URI as `operation`,
        // including temporal counterexample steps.
        assert_eq!(
            step["transition"]["operation"],
            "ix://test/counter/Counter/inc"
        );
        // FSpec FR-181 (FR-181-AC-21) and FSL FR-120: a reference's `identity`
        // is the lowercase hex of the object identity's UTF-8 bytes, here
        // those of `queue-east`.
        assert_eq!(
            step["transition"]["receiver"]["identity"],
            "71756575652d65617374"
        );
        // A written State holds only its unpadded base64url canonical key.
        // Inspect those original bytes to retain the post-state value checks.
        let post_state = &step["post_state"];
        assert_eq!(post_state, &json!({"key": post_state["key"]}));
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(post_state["key"].as_str().expect("written state key"))
            .expect("unpadded base64url state key");
        let state: Value = serde_json::from_slice(&bytes).expect("canonical state bytes");
        let record = &state["semantic"]["entries"][0]["value"]["entries"][0]["value"];
        assert_eq!(record["fields"][0]["name"], "value");
        assert_eq!(
            record["fields"][0]["value"],
            json!({"type":"integer","value":expected})
        );
    }
    Ok(())
}

fn proof(case: &CliCase, item: &Value) -> Result<(), ContractError> {
    assert_eq!(item["claim_name"], "WithinCapacity");
    assert_eq!(item["record"]["result"], "proved");
    assert_eq!(item["record"]["certification"], "certified");
    assert_eq!(item["record"]["basis"], json!({"type":"exhaustive"}));
    assert_eq!(item["record"]["backend"], "en-1");
    assert_eq!(item["certificate"]["accepted"], true);
    assert_eq!(item["certificate"]["checker"], "en-1-closure");
    // FSL FR-621 "Node ids in an item": the request claim holds its node id
    // with `{"node": i}` index segments, and the certificate identity's
    // `node_id` is the structural id. A reader resolves the held id through the
    // package graph and gets that id (as FR-621-AC-16 requires of an exact
    // item).
    assert_eq!(
        resolve(&package_graph(case)?, &item["request"]["claim"]["node"]),
        item["certificate"]["identity"]["node_id"]
    );
    assert_eq!(item["certificate"]["identity"]["model"], "test/counter");
    assert_eq!(item["exploration"]["states"], "3");
    assert_eq!(item["exploration"]["transitions"], "2");
    assert!(item.get("counterexample").is_none());
    assert_eq!(item["request"]["candidates"]["backends"], json!(["en-1"]));
    Ok(())
}

/// The semantic graph of the package the workflow request compiles to.
fn package_graph(case: &CliCase) -> Result<Value, ContractError> {
    // One case is read more than once, and FSL never overwrites an output.
    if !case.directory().join("data/package.json").exists() {
        let request: Value = serde_json::from_slice(&read(case, "data/request.json"))?;
        let compile = json!({"format":"native-compile/1","request":{
            "program": request["request"]["program"],
            "models": request["request"]["models"],
        }});
        case.write("data/compile.json", &serde_json::to_vec(&compile)?)?;
        let output = case.run(&[
            "compile",
            "data/compile.json",
            "--output",
            "data/package.json",
            "--format",
            "json",
        ])?;
        assert_eq!(output.0.status.code(), Some(0), "{output:?}");
    }
    let package: Value = serde_json::from_slice(&read(case, "data/package.json"))?;
    Ok(package["semantic_graph"].clone())
}

fn read(case: &CliCase, relative: &str) -> Vec<u8> {
    std::fs::read(case.directory().join(relative)).expect("a case file")
}

/// The structural id of `graph.nodes[index]`: FSpec FR-322 writes a node-held
/// id's operand as `{"operand": k}`, naming entry `k` of the node's operand row.
fn structural(graph: &Value, index: &Value) -> Value {
    let index = usize::try_from(index.as_u64().expect("a graph index")).expect("index fits");
    let mut id = graph["nodes"][index]["node_id"].clone();
    for segment in id["path"].as_array_mut().expect("a node path") {
        if let Some(slot) = segment["operand"].as_u64() {
            let slot = usize::try_from(slot).expect("slot fits");
            *segment = structural(graph, &graph["operand_rows"][index][slot]);
        }
    }
    id
}

/// A document-held id with every `{"node": i}` index segment resolved.
fn resolve(graph: &Value, held: &Value) -> Value {
    let mut id = held.clone();
    let path = id["path"].as_array_mut().expect("a held node path");
    assert!(
        path.iter().any(|segment| segment["node"].is_u64()),
        "{held}"
    );
    for segment in path {
        if segment["node"].is_u64() {
            *segment = structural(graph, &segment["node"]);
        }
    }
    id
}

/// Trace: FR-022-AC-1; FR-022-AC-8
#[test]
fn complete_certified_proof_has_no_aggregate_gap() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["items"] = json!([{"claim":"WithinCapacity"}]);
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        0,
        "success",
    );
    assert_eq!(value["aggregate"], json!({"status":"complete","gaps":[]}));
    assert_eq!(value["last_stage"], "S6c");
    proof(&case, &value["items"][0])?;
    assert!(value["registry"]
        .as_array()
        .unwrap()
        .iter()
        .any(|engine| engine["backend"] == "en-1"));
    Ok(())
}

/// Trace: FR-022-AC-3
#[test]
fn exploration_budget_cannot_be_reported_as_proof() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["items"] =
        json!([{"claim":"WithinCapacity","temporal":{"limits":{"max_states":1}}}]);
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        22,
        "incomplete",
    );
    let item = &value["items"][0];
    assert_eq!(item["record"]["result"], "incomplete");
    assert!(
        item["record"]["cause"].to_string().contains("max_states"),
        "{item}"
    );
    assert!(item.get("counterexample").is_none());
    assert!(item.get("certificate").is_none());
    assert_eq!(value["aggregate"]["status"], "incomplete");
    assert_eq!(item["request"]["temporal"]["limits"]["max_states"], 1);
    Ok(())
}

/// Trace: FR-022-AC-3
#[test]
fn an_expired_whole_request_deadline_is_incomplete() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["deadline_ms"] = json!(0);
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        22,
        "incomplete",
    );
    assert_eq!(value["last_stage"], Value::Null);
    assert_eq!(value["items"].as_array().unwrap().len(), 2, "{value}");
    for item in value["items"].as_array().unwrap() {
        assert_eq!(item["record"]["result"], "incomplete", "{item}");
        assert_eq!(
            item["record"]["cause"],
            json!({"kind":"cancelled","source":"deadline"}),
            "{item}"
        );
        assert!(item.get("certificate").is_none());
        assert!(item.get("counterexample").is_none());
    }
    Ok(())
}

/// Trace: FR-022-AC-4; FR-022-AC-7
#[test]
fn unknown_backend_keeps_the_other_item_and_precise_disposition() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["items"][1]["backend"] = json!("contract-missing-engine");
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        20,
        "refusal",
    );
    proof(&case, &value["items"][0])?;
    let item = &value["items"][1];
    assert_eq!(item["request_index"], 1);
    assert_eq!(item["record"]["settled_by"], "disposition");
    assert!(item["record"].get("backend").is_none());
    assert_eq!(item["record"]["diagnostic"]["code"], "invalid_capability");
    assert_eq!(item["record"]["diagnostic"]["cause"], "unknown-backend");
    assert!(item["record"]["diagnostic"]
        .to_string()
        .contains("contract-missing-engine"));
    let text = case.run(&["analyze", "data/request.json"])?;
    assert_eq!(text.0.status.code(), Some(20));
    assert!(text
        .stdout_text()?
        .contains("1 NeverFull invalid-request invalid_capability/unknown-backend"));
    Ok(())
}

/// Trace: FR-022-AC-4
#[test]
fn an_existing_engine_without_the_requested_form_is_unsupported() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["items"] = json!([{"claim":"WithinCapacity","backend":"en-6"}]);
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        21,
        "unsupported",
    );
    let record = &value["items"][0]["record"];
    assert_eq!(record["result"], "unsupported");
    assert_eq!(record["diagnostic"]["code"], "unsupported_projection");
    assert_eq!(
        record["diagnostic"]["cause"],
        "unsupported-requested-capability"
    );
    Ok(())
}

/// Trace: FR-022-AC-5
/// FSL FR-620: per-item name/kind refusals do not suppress other items.
#[test]
fn unknown_claim_and_inapplicable_kind_are_local_dispositions() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    for (item, cause) in [
        (json!({"claim":"UnknownQueueRule"}), "unknown-claim"),
        (
            json!({"claim":"NeverFull","kind":"value-validity"}),
            "inapplicable-kind",
        ),
    ] {
        request["request"]["items"] = json!([item,{"claim":"WithinCapacity"}]);
        write_request(&case, &request)?;
        let value = document(
            &case.run(&["analyze", "data/request.json", "--format", "json"])?,
            20,
            "refusal",
        );
        let refused = &value["items"][0];
        assert_eq!(refused["request_index"], 0);
        assert_eq!(refused["record"]["settled_by"], "disposition");
        assert_eq!(
            refused["record"]["diagnostic"]["code"],
            "invalid_capability"
        );
        assert_eq!(refused["record"]["diagnostic"]["cause"], cause, "{refused}");
        assert!(refused["record"].get("backend").is_none());
        assert_eq!(value["items"][1]["request_index"], 1);
        proof(&case, &value["items"][1])?;
    }
    Ok(())
}

/// Trace: FR-022-AC-2
/// FSL FR-621 aggregate considers required items; violation remains a violation.
#[test]
fn an_optional_refutation_does_not_claim_incomplete_required_proofs() -> Result<(), ContractError> {
    let (case, mut request) = setup()?;
    request["request"]["items"][1]["required"] = json!(false);
    write_request(&case, &request)?;
    let value = document(
        &case.run(&["analyze", "data/request.json", "--format", "json"])?,
        10,
        "violation",
    );
    assert_eq!(value["aggregate"], json!({"status":"complete","gaps":[]}));
    assert_eq!(value["items"][1]["record"]["result"], "refuted");
    assert_eq!(value["items"][1]["replay"]["reproduced"], true);
    Ok(())
}
