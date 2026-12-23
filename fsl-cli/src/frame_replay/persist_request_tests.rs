// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::RefCell;

use filament_exact::{Bounds, Cancel, NodeKey, StorageBudget, StorageClass, ValueLimits};
use fsl_package_base::wire_id::WireGraph;
use ix_trace_rs::trace;
use serde_json::json;

use super::{provisions, Context, RequestView};

#[test]
#[trace("FR-026-AC-8", "FSpec-FR-336-AC-24")]
fn the_fsl_decoder_reads_the_request_persist_writes_with_its_value_limits() {
    let cancel = Cancel::new();
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        cancel.clone(),
    );
    let storage = StorageBudget::new(StorageClass::Retained, 1 << 20);
    let node = NodeKey::construct(
        "example".to_owned(),
        vec![filament_exact::PathSegment::Text("check".to_owned())],
        0,
        &bounds,
        &storage,
    )
    .expect("a node key");
    let id = fsl_package_base::wire_id::structural_id(&node);
    let graph = WireGraph::new([&id], &bounds, &storage).expect("a one-node graph");
    let node_id = graph.wire_value(&node).expect("the node's wire id");

    // A hand-written frame request gives the decoder's own carrier to persist.
    let seed = json!({
        "profile_selections": [],
        "package": {"semantic_graph": {"nodes": [{"node_id": node_id}]}},
        "dependencies": [],
        "replay_target": {
            "members": {"frame_operation": {"object": "Bank::Account", "operation": "deposit"}},
            "arguments": false,
            "occurrence_key": null,
            "over": null,
        },
        "source": {"kind": "witness", "transcript": "<<<assertion|h|plain check|x=1>>>"},
        "obligation_identity": {"node_id": node_id, "model": null, "ordinal": 0},
        "backend": "plain-backend",
        "state_environment": [],
        "evaluation_bounds": {},
        "stage_limits": {},
        "supplied_limits": null,
        "object_environment": null,
        "declared_domains": [],
        "byte_provision": [],
    });
    let decode = |bytes: &[u8]| {
        fsl_command::replay_request::read(
            bytes,
            1 << 20,
            &bounds,
            &storage,
            |path, _pointer| Err::<Vec<u8>, _>(format!("unwritten provision {path}")),
            Vec::new(),
        )
        .expect("FSL reads the request")
    };
    let mut wire = decode(&serde_json::to_vec(&seed).expect("the seed encodes"));
    // Distinct non-default counters: a dropped or crossed member cannot pass.
    wire.value_limits = ValueLimits {
        integer_bits: 4_001,
        decimal_digits: 4_002,
        scale_expansion: 4_003,
        text_input_bytes: 4_004,
        text_scalars: 4_005,
        normalized_scalars: 4_006,
        unit_edges: 207,
        value_occurrences: 4_008,
    };

    let context = Context {
        graph: &graph,
        bounds: &bounds,
        storage: &storage,
        node_failure: RefCell::new(None),
    };
    let rows = provisions(&wire).expect("distinct provision labels");
    let written = serde_json::to_vec(&RequestView {
        wire: &wire,
        rows: &rows,
        context: &context,
    })
    .expect("persist encodes the request");

    for definition in ["ReplayRequest", "FrameReplayRequest"] {
        let schema = super::super::schema_for(definition).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&written).unwrap();
        let value = if definition == "ReplayRequest" { value } else { json!({"format":"native-frame-replay/1","request":value,"envelope":{}}) };
        for error in schema.iter_errors(&value) {
            eprintln!("SCHEMA-PROBE {definition} at {} schema {}: {}", error.instance_path(), error.schema_path(), error.to_string().chars().take(200).collect::<String>());
        }
    }

    let read = decode(&written);
    assert_eq!(read.value_limits, wire.value_limits);
}
