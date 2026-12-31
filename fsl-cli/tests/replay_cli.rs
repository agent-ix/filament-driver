// SPDX-License-Identifier: AGPL-3.0-or-later
//! `fsl replay` (FSpec FR-715, FSL FR-862): the verb hands a
//! `native-replay/1` request file to FSL's one replay reader. A complete
//! request over a compiled package replays and writes the FR-323 `results`
//! document; a `clocks` member is refused at stage `request` because a replay
//! reads its clocks from the proving package (FSL FR-640, FR-023); a request
//! file of another format is refused before FSL runs it.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{num::NonZeroU64, time::Duration};

use filament_contract_codegen::{
    state_frame_capture_support as frame_capture, ProofCeilings, WitnessDecodeLimits,
};
use filament_exact::{Bounds, Cancel, Identifier, StorageBudget};
use filament_semantic_value::catalog::Category;
use fsl_foundation::{exec::Exec, BackendId, QualifiedName, SourceIdentity};
use fsl_package_base::wire_id::WireGraph;
use fsl_replay::{CallerLimits, ReplayContextRun, ReplayRequestWire};
use fsl_replay_spine::{
    route::{route_bounds, route_exec},
    spine::{
        call_site::{call_site, value_identity::declaration_occurrence, CallSiteInputs},
        DependencyInput, SuppliedLibrary,
    },
};
use ix_trace_rs::trace;
use serde_json::{json, Value};

#[path = "../src/frame_replay.rs"]
#[allow(dead_code)] // only the capture and its transport are used here
mod frame_replay;

#[path = "common/test_provider_path.rs"]
mod test_provider_path;

const FSL: &str = env!("CARGO_BIN_EXE_fsl");
const AUTHORITY: &str = "agent-ix";
const PROGRAM_ID: &str = "test:replay-program";
const LIBRARY_ID: &str = "test:replay-plant";
const LIBRARY: &str = "test/plant";
const PROGRAM: &str = "language \"ix:native\" edition \"1-draft\";\n\
     profile v = \"filament.value.complete/v1\";\n\
     import \"test/plant\" as P;\n\
     function entry using v(): Boolean pure { 1 = 2 }\n";
const LIBRARY_SOURCE: &str = "language \"ix:native\" edition \"1-draft\";\n\
     profile v = \"filament.value.complete/v1\";\n\
     function flag using v(): Boolean pure { true }\n";

fn refusal_code() -> i32 {
    i32::from(Category::Refusal.exit_code())
}

fn fsl(arguments: &[&str]) -> Output {
    Command::new(FSL).args(arguments).output().expect("run fsl")
}

fn replay(request: &Path, format: &str) -> Output {
    fsl(&[
        "replay",
        request.to_str().expect("a UTF-8 path"),
        "--format",
        format,
    ])
}

fn replay_configured(request: &Path, config: &Path) -> Output {
    Command::new(FSL)
        .arg("replay")
        .arg(request)
        .arg("--provider-config")
        .arg(config)
        .args(["--format", "json"])
        .output()
        .expect("run configured replay")
}

fn starting_provider_config(directory: &Path, marker: &Path) -> PathBuf {
    write(
        directory,
        "providers.json",
        &json!({
            "format": "filament.provider-config/v1",
            "providers": [{"path": test_provider_path::executable(), "arguments": [
                "agent-ix/provider/test", "unbounded", "proved", "-", "-", "-", "-",
                marker.to_str().expect("UTF-8 marker")
            ]}]
        }),
    )
}

fn document(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
}

fn write(directory: &Path, name: &str, value: &Value) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, value.to_string()).expect("a test file");
    path
}

/// The request's evaluation bounds: the eight value-limit counters as
/// canonical decimal strings.
fn evaluation_bounds() -> Value {
    json!({
        "value.integer_bits": "4096", "value.decimal_digits": "4096",
        "value.scale_expansion": "4096", "value.text_input_bytes": "1048576",
        "value.text_scalars": "1048576", "value.normalized_scalars": "1048576",
        "value.unit_edges": "256", "value.value_occurrences": "1048576",
    })
}

/// A replay request in FSpec FR-336's mapping, well formed in shape, with
/// `extra` merged into it; the refusals below are decided before its package
/// is admitted.
fn shaped_request(extra: &Value) -> Value {
    let mut request = json!({
        "profile_selections": [],
        "package": {},
        "dependencies": [],
        "replay_target": {"members": {"function": "entry"}},
        "source": {"kind": "input", "assignments": []},
        "obligation_identity": {"node_id": {}, "model": null, "ordinal": "0"},
        "backend": "fsl",
        "state_environment": [],
        "evaluation_bounds": evaluation_bounds(),
        "stage_limits": {},
        "supplied_limits": null,
        "object_environment": null,
        "declared_domains": [],
        "byte_provision": []
    });
    if let (Some(members), Some(added)) = (request.as_object_mut(), extra.as_object()) {
        for (name, value) in added {
            members.insert(name.clone(), value.clone());
        }
    }
    json!({"format": "native-replay/1", "request": request})
}

/// Assert `output` is the replay's `invalid-request` refusal naming `member`,
/// with no result written and no stage reached.
fn assert_request_refusal(output: &Output, member: &str) {
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let document = document(output);
    assert_eq!(document["operation"], "replay", "{document}");
    assert_eq!(document["category"], "refusal", "{document}");
    assert_eq!(document["last_stage"], Value::Null, "{document}");
    assert!(document.get("results").is_none(), "{document}");
    let diagnostic = &document["diagnostics"][0];
    assert_eq!(diagnostic["code"], "invalid-request", "{document}");
    let message = diagnostic["message"].as_str().expect("a message");
    assert!(
        message.contains(&format!("\"{member}\"")) || message.contains(&format!("/{member}")),
        "the refusal names {member}: {message}"
    );
}

/// FSL FR-640-AC-8, FSpec FR-715-AC-1 (negative half): a replay request
/// carrying `clocks` refuses at stage `request`, `invalid-request`, exit 20,
/// naming `clocks`, with no result; an unknown member and a missing member
/// refuse the same way through the same reader.
#[trace("TC-037", "FR-640-AC-8", "FR-862-AC-1", "FSpec-FR-715-AC-1")]
#[test]
fn a_replay_request_carrying_clocks_refuses_at_stage_request() {
    let directory = tempfile::tempdir().expect("a test folder");
    let clocks = shaped_request(&json!({"clocks": {"plant": {"kind": "timed", "unit": "ms"}}}));
    assert_request_refusal(
        &replay(&write(directory.path(), "clocks.json", &clocks), "json"),
        "clocks",
    );
    let extra = shaped_request(&json!({"extra": true}));
    assert_request_refusal(
        &replay(&write(directory.path(), "extra.json", &extra), "json"),
        "extra",
    );
    let empty = json!({"format": "native-replay/1", "request": {}});
    assert_request_refusal(
        &replay(&write(directory.path(), "empty.json", &empty), "json"),
        "profile_selections",
    );
}

/// FSpec FR-301-AC-4: the clocks refusal in text mode is written, not
/// silent, and keeps exit 20.
#[trace("TC-037", "FR-640-AC-8", "FSpec-FR-301-AC-4")]
#[test]
fn a_clocks_refusal_in_text_mode_is_written() {
    let directory = tempfile::tempdir().expect("a test folder");
    let clocks = shaped_request(&json!({"clocks": {"plant": {"kind": "timed", "unit": "ms"}}}));
    let output = replay(&write(directory.path(), "clocks.json", &clocks), "text");
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("invalid-request"), "{text}");
    assert!(text.contains("clocks"), "{text}");
}

/// A request file of another format is refused naming `native-replay/1`
/// before FSL reads it, so `replay` never runs a run request.
#[trace("TC-037", "FSpec-FR-715-AC-1")]
#[test]
fn a_request_of_another_format_is_not_replayed() {
    let directory = tempfile::tempdir().expect("a test folder");
    let run = json!({"format": "native-run/1", "request": {
        "models": [], "program": {"source": {"file": "unit.fsl"}},
        "call": {"function": "entry", "arguments": []}}});
    let output = replay(&write(directory.path(), "run.json", &run), "json");
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let document = document(&output);
    assert_eq!(document["operation"], "replay", "{document}");
    let diagnostic = &document["diagnostics"][0];
    assert_eq!(diagnostic["code"], "invalid-request", "{document}");
    let message = diagnostic["message"].as_str().expect("a message");
    assert!(
        message.contains("native-replay/1") && message.contains("native-run/1"),
        "{message}"
    );
}

/// FSpec FR-301-AC-4: `replay` with no request operand, or with two, is a
/// usage refusal, exit 20, never the unrouted-verb result.
#[trace("TC-037", "FSpec-FR-301-AC-4")]
#[test]
fn replay_without_one_request_operand_is_a_usage_refusal() {
    for arguments in [
        &["replay", "--format", "json"][..],
        &["replay", "a.json", "b.json", "--format", "json"],
    ] {
        let output = fsl(arguments);
        assert_eq!(output.status.code(), Some(refusal_code()), "{arguments:?}");
        let document = document(&output);
        assert_eq!(document["operation"], "replay", "{document}");
        let message = document["diagnostics"][0]["message"]
            .as_str()
            .expect("a message");
        assert!(
            message.starts_with("usage: fsl replay [options] <request-file>"),
            "{message}"
        );
    }
}

fn source(file: &str, identity: &str) -> Value {
    json!({"file": file, "authority": AUTHORITY, "identity": identity,
        "document": "Replay", "formal_revision": 1})
}

/// The bounds a test route runs under, at the caller's default value limits.
fn test_bounds() -> Bounds {
    route_bounds(CallerLimits::default().value, &Cancel::new())
}

fn identifier(name: &str, bounds: &Bounds, storage: &StorageBudget) -> Identifier {
    Identifier::construct(name.to_owned(), bounds, storage).expect("an identifier")
}

fn entry(exec: &Exec<'_>) -> QualifiedName {
    QualifiedName::parse("entry", exec.bounds(), exec.storage().budget()).expect("a qualified name")
}

/// Compile the program and its library with `fsl compile --output`, and
/// return the checked package document.
fn compile_package(directory: &Path) -> Value {
    std::fs::write(directory.join("unit.native"), PROGRAM).expect("the program");
    std::fs::write(directory.join("plant.native"), LIBRARY_SOURCE).expect("the library");
    let request = write(
        directory,
        "compile.json",
        &json!({"format": "native-compile/1", "request": {
            "models": [],
            "program": {"source": source("unit.native", PROGRAM_ID)},
            "libraries": [{"identity": LIBRARY, "source": source("plant.native", LIBRARY_ID)}]}}),
    );
    let package = directory.join("package.json");
    let output = fsl(&[
        "compile",
        request.to_str().expect("a UTF-8 path"),
        "--output",
        package.to_str().expect("a UTF-8 path"),
        "--format",
        "json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&std::fs::read(&package).expect("the package")).expect("JSON")
}

/// The `native-replay/1` request replaying `entry` over `package`, with the
/// sources supplied as `byte_provision` files.
fn claim_free_request(package: &Value) -> Value {
    let dependencies = DependencyInput::new([SuppliedLibrary {
        identity: LIBRARY.to_owned(),
        source: SourceIdentity::new(AUTHORITY, LIBRARY_ID),
        path: "plant.native".to_owned(),
        bytes: LIBRARY_SOURCE.as_bytes().to_vec(),
    }])
    .expect("the library input");
    let bounds = test_bounds();
    let exec = route_exec(&bounds);
    let storage = exec.storage().budget();
    let site = call_site::<fsl_package_write::UseEmissionBudget, _>(
        &fsl_cst::ParserContext::new(),
        SourceIdentity::new(AUTHORITY, PROGRAM_ID),
        fsl_replay_spine::spine::call_site::CallSiteUnit::new(
            package["name"].as_str().expect("a package name"),
            "unit.native",
            PROGRAM.as_bytes(),
        ),
        CallSiteInputs {
            packages: &fsl_model_intake::ModelPackageInput::new(),
            dependencies: &dependencies,
            clocks: &fsl_replay_base::shared_wire::request_clocks::RequestClocks::default(),
        },
        &entry(&exec),
        &exec,
    )
    .expect("the call site resolves");
    let graph = WireGraph::of_package_value(package, &bounds, storage).expect("the package graph");
    let occurrence = &site.site.declaration;
    let obligation = site.site.obligation_identity();
    // The negative fixture deliberately supplies no source observation.
    // Adding a selection cannot give ClaimFree the documents FR-071 requires.
    let invocation = json!({"authority": AUTHORITY, "identity": "replay-run",
        "revision_namespace": "fixture", "revision": "replay-1"});
    json!({"format": "native-replay/1", "request": {
        "invocation": invocation,
        "profile_selections": [],
        "package": package,
        "dependencies": [{"identity": LIBRARY,
            "sources": [{"authority": AUTHORITY, "identity": LIBRARY_ID}]}],
        "replay_target": {
            "members": {"function": "entry"},
            "arguments": false,
            "occurrence_key": {
                "node_id": graph.wire_value(occurrence.node()).expect("a node id"),
                "role": occurrence.origin().role().as_str(),
                "ordinal": occurrence.origin().ordinal().to_string()},
            "over": null},
        "source": {"kind": "claim_free"},
        "obligation_identity": {
            "node_id": graph.wire_value(obligation.node()).expect("a node id"),
            "model": null,
            "ordinal": obligation.ordinal()},
        "backend": "fsl-replay-cli",
        "state_environment": [],
        "evaluation_bounds": evaluation_bounds(),
        "stage_limits": {},
        "supplied_limits": null,
        "object_environment": null,
        "declared_domains": [],
        "byte_provision": [
            {"authority": AUTHORITY, "identity": PROGRAM_ID, "bytes_path": "unit.native"},
            {"authority": AUTHORITY, "identity": LIBRARY_ID, "bytes_path": "plant.native"}]
    }})
}

enum FunctionClaim {
    Declaration,
    Application,
}

/// The declaration occurrence comes from the same checked unit that supplies
/// the package and context. The context derives its replay obligation.
fn declaration_request(run: &ReplayContextRun<'_>) -> ReplayRequestWire {
    use fsl_replay::spine::{self, ParseRequest, UnitCheckOptions};
    use fsl_replay::{PluginReplayContext, PluginReplayInvocation};

    let bounds = run.exec.bounds();
    let storage = run.exec.storage().budget();
    let cancel = bounds.cancel();
    let parsed = spine::parse(
        &ParseRequest {
            source: &run.unit.source,
            path: run.unit.path,
            bytes: run.unit.bytes,
        },
        run.limits.spine.source,
        cancel,
    )
    .expect("the replay source parses")
    .into_value();
    let models = spine::select(
        &parsed,
        run.packages,
        run.limits.spine.model,
        bounds,
        storage,
    )
    .expect("the replay model selections are admitted")
    .into_value();
    let checked = spine::check(
        &parsed,
        UnitCheckOptions::new(
            run.unit.package_name.clone(),
            &models,
            run.dependencies,
            run.limits.spine,
            bounds,
            storage,
        ),
    )
    .expect("the replay program checks")
    .into_value();
    let emitted = spine::package(&checked, spine::PackageEmissionLimits::default(), cancel)
        .expect("the checked replay program packages")
        .into_value();
    let graph = checked.package().checker_record();
    let callable = graph
        .checked()
        .functions()
        .callable(&run.call.function)
        .expect("the program declares the function");
    let declaration = declaration_occurrence(callable.identity().clone(), bounds, storage)
        .expect("the declaration occurrence");
    PluginReplayContext::new(
        &checked,
        &emitted,
        &models,
        run.limits,
        PluginReplayInvocation::new(
            run.source_invocation.clone(),
            run.invocation.clone(),
            run.observation.clone(),
            run.source_documents.clone(),
        ),
        run.exec,
    )
    .expect("the replay context is built")
    .request(
        &declaration,
        &[],
        &BackendId::new("fsl-replay-cli"),
        Vec::new(),
        run.exec,
    )
    .expect("the function declaration issues its own Input request")
}

/// Bind the selected claim using supplied invocation and pre-snapshot documents.
fn function_request(package: &Value, claim: FunctionClaim) -> ReplayRequestWire {
    use filament_semantic_value::value_path::ObservationIdentity;
    use fsl_replay::{Call, CallOutcome, CallValue, InvocationDocumentRef};

    let invocation = InvocationDocumentRef {
        authority: AUTHORITY.to_owned(),
        identity: "replay-run".to_owned(),
        revision_namespace: "fixture".to_owned(),
        revision: "replay-1".to_owned(),
    };
    let observation = ObservationIdentity {
        authority: AUTHORITY.to_owned(),
        identity: "replay-supplied-pre".to_owned(),
    };
    let supplied_invocation = json!({
        "format": "filament.state.invocation/v1",
        "identity": {"authority":invocation.authority,"identity":invocation.identity},
        "context": PROGRAM_ID, "operation": "test:entry",
        "self": {"population":"test:objects","key":"replay"},
        "pre": {"identity":{"authority":observation.authority,"identity":observation.identity}},
        "post": {"identity":{"authority":AUTHORITY,"identity":"replay-supplied-post"}},
        "parameters":{}, "result":false, "created":[], "deleted":[],
    });
    let supplied_pre = json!({
        "format":"filament.state.snapshot/v1",
        "identity":{"authority":observation.authority,"identity":observation.identity},
        "invocation":{"authority":invocation.authority,"identity":invocation.identity},
        "observation":"pre", "populations":[],
    });
    let source_documents = [supplied_invocation, supplied_pre]
        .iter()
        .map(|document| serde_json::to_vec(document).unwrap())
        .collect();
    let dependencies = DependencyInput::new([SuppliedLibrary {
        identity: LIBRARY.to_owned(),
        source: SourceIdentity::new(AUTHORITY, LIBRARY_ID),
        path: "plant.native".to_owned(),
        bytes: LIBRARY_SOURCE.as_bytes().to_vec(),
    }])
    .unwrap();
    let caller = fsl_replay::CallerLimits::default();
    let cancel = Cancel::new();
    let bounds = route_bounds(caller.value, &cancel);
    let exec = route_exec(&bounds);
    let call = Call {
        clocks: Default::default(),
        wire_arguments: Vec::new(),
        canonical_values: false,
        snapshot: None,
        function: "entry".to_owned(),
        arguments: Vec::new(),
        accounting: caller.value,
        storage: Default::default(),
        supplied: filament_semantic_value::supplied_stop::SuppliedLimits::default(),
        backend: fsl_replay::ExecutionBackendChoice::Interpreter,
        live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
    };
    let request = ReplayContextRun {
        unit: fsl_replay::CompileUnit {
            source: SourceIdentity::new(AUTHORITY, PROGRAM_ID),
            package_name: package["name"].as_str().unwrap().to_owned(),
            path: "unit.native",
            bytes: PROGRAM.as_bytes(),
        },
        packages: &fsl_model_intake::ModelPackageInput::new(),
        dependencies: &dependencies,
        limits: caller,
        invocation: invocation.clone(),
        source_invocation: invocation,
        observation,
        source_documents,
        call: &call,
        objects: &fsl_replay::ObjectEnvironment::default(),
        exec: &exec,
    };
    let declaration = match claim {
        FunctionClaim::Declaration => Some(declaration_request(&request)),
        FunctionClaim::Application => None,
    };
    let run = fsl_replay::run_with_replay_context(request)
        .expect("supplied documents and the actual false call produce a replay context");
    assert!(
        matches!(
            run.outcome(),
            CallOutcome::Completed(CallValue::Boolean(false))
        ),
        "the function actually evaluates false: {:?}",
        run.outcome()
    );
    if let Some(wire) = declaration {
        return wire;
    }
    let member = run
        .requirements()
        .members()
        .first()
        .expect("the comparison has a bound call item");
    run.context()
        .request(
            run.context().run_token(),
            member.request_index(),
            &[],
            &BackendId::new("fsl-replay-cli"),
            Vec::new(),
            &exec,
        )
        .expect("the Input request is bound to the actual application member")
}

fn assert_cli_package(wire: &ReplayRequestWire, package: &Value) -> Value {
    let run_package: Value = serde_json::from_slice(wire.package.bytes()).unwrap();
    assert_eq!(
        &run_package, package,
        "the replay context and CLI compile retain the same proved package"
    );
    run_package
}

fn replay_request(directory: &Path, package: &Value) -> Value {
    let wire = function_request(package, FunctionClaim::Declaration);
    replay_transport(directory, package, &wire)
}

fn replay_transport(directory: &Path, package: &Value, wire: &ReplayRequestWire) -> Value {
    let run_package = assert_cli_package(wire, package);
    let bounds = test_bounds();
    let exec = route_exec(&bounds);
    let graph =
        WireGraph::of_package_value(&run_package, &bounds, exec.storage().budget()).unwrap();
    assert!(wire.profile_selections.is_empty() && wire.declared_domains.is_empty());
    assert!(wire.state_environment.entries().is_empty());
    assert!(
        wire.supplied_limits.is_none()
            && wire.object_environment.is_none()
            && wire.certificate.is_none()
    );
    assert!(wire.replay_target.over.is_none() && !wire.replay_target.arguments);
    let dependencies = wire.dependencies.iter().map(|dependency| {
        assert!(dependency.refinement_internals.is_none());
        json!({"identity":dependency.identity,"sources":dependency.sources.iter()
            .map(|(authority,identity)| json!({"authority":authority,"identity":identity})).collect::<Vec<_>>()})
    }).collect::<Vec<_>>();
    let mut transport = json!({"format":"native-replay/1","request":{
        "package":run_package,"profile_selections":[],"dependencies":dependencies,
        "replay_target":{"members":{"function":wire.replay_target.members.function.as_ref().unwrap().render_dotted()},
            "arguments":wire.replay_target.arguments,"over":null},
        "backend":wire.backend,"state_environment":[],"supplied_limits":null,
        "object_environment":null,"declared_domains":[],
    }});
    let request = &mut transport["request"];
    let selected = wire.source_invocation.as_ref().unwrap();
    request["source"] = json!({"kind":"input","assignments":[],"invocation":{
        "authority":selected.authority,"identity":selected.identity,
        "revision_namespace":selected.revision_namespace,"revision":selected.revision,
    }});
    let selected = wire.invocation.as_ref().unwrap();
    request["invocation"] = json!({"authority":selected.authority,"identity":selected.identity,
        "revision_namespace":selected.revision_namespace,"revision":selected.revision});
    let selected = wire.observation.as_ref().unwrap();
    request["observation"] = json!({"authority":selected.authority,"identity":selected.identity});
    let occurrence = wire.replay_target.occurrence_key.as_ref().unwrap();
    request["replay_target"]["occurrence_key"] = json!({
        "node_id":graph.wire_value(occurrence.node()).unwrap(),
        "role":occurrence.origin().role().as_str(),"ordinal":occurrence.origin().ordinal().to_string(),
    });
    request["obligation_identity"] = json!({
        "node_id":graph.wire_value(wire.obligation_identity.node()).unwrap(),
        "model":wire.obligation_identity.model().map(|model| model.as_str()),
        "ordinal":wire.obligation_identity.ordinal(),
    });
    request["stage_limits"] = wire
        .stage_limits
        .iter()
        .map(|(name, bound)| (name.clone(), Value::String(bound.to_string())))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let limits = wire.value_limits;
    request["evaluation_bounds"] = json!({
        "value.integer_bits":limits.integer_bits.to_string(), "value.decimal_digits":limits.decimal_digits.to_string(),
        "value.scale_expansion":limits.scale_expansion.to_string(), "value.text_input_bytes":limits.text_input_bytes.to_string(),
        "value.text_scalars":limits.text_scalars.to_string(), "value.normalized_scalars":limits.normalized_scalars.to_string(),
        "value.unit_edges":limits.unit_edges.to_string(), "value.value_occurrences":limits.value_occurrences.to_string(),
    });
    assert!(wire.declared_domains.is_empty() && wire.profile_selections.is_empty());
    assert!(
        matches!(*wire.source, fsl_replay::ReplaySource::Input(ref assignments) if assignments.is_empty())
    );
    let mut provisions = Vec::new();
    for (index, (authority, identity, bytes)) in wire.byte_provision.iter().enumerate() {
        let path = format!("supplied-source-{index}.native");
        std::fs::write(directory.join(&path), bytes).unwrap();
        provisions.push(json!({"authority":authority,"identity":identity,"bytes_path":path}));
    }
    for (index, bytes) in wire.documents.iter().enumerate() {
        let identity = fsl_semantics_model::model::observation::document_reference(bytes)
            .expect("supplied source document identity");
        let path = format!("supplied-observation-{index}.json");
        std::fs::write(directory.join(&path), bytes).unwrap();
        provisions.push(
            json!({"authority":identity.authority,"identity":identity.identity,"bytes_path":path}),
        );
    }
    request["byte_provision"] = provisions.into();
    transport
}

fn replay_input(wire: ReplayRequestWire) -> fsl_replay::InputArmResult {
    use fsl_foundation::budget::{OutputAdmission, OutputAdmissionLimits};
    use fsl_replay::{ReplayJob, ReplayResult};

    let caller = fsl_replay::CallerLimits::default();
    let mut output = OutputAdmission::new(OutputAdmissionLimits {
        projected_nodes: caller.spine.package.projected_nodes,
    });
    let cancel = Cancel::new();
    let bounds = route_bounds(caller.value, &cancel);
    let exec = route_exec(&bounds);
    let storage = exec.storage().budget();
    let mut context =
        fsl_replay_spine::route::route_ctx_with_owner(&bounds, storage.clone(), &cancel);
    let result = fsl_replay::replay(ReplayJob::new(
        fsl_replay::decode_replay_request(wire, caller.replay),
        &fsl_model_intake::ModelPackageInput::new(),
        caller.replay,
        &mut context,
        &mut output,
        storage,
    ))
    .expect("the owner accepts the original Input request");
    let ReplayResult::Input(input) = result else {
        panic!("expected the original Input result: {result:?}");
    };
    input
}

/// The declaration's row and text result line survive the public request transport.
#[trace("FR-290-AC-12", "FR-072-AC-1", "FSpec-FR-197-AC-29")]
#[test]
fn function_declaration_reproduces_as_input() {
    use fsl_replay::{EvaluatedValue, InputSettlement};

    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let wire = function_request(&package, FunctionClaim::Declaration);
    let transport = replay_transport(directory.path(), &package, &wire);
    let input = replay_input(wire);
    assert_eq!(
        input.settlement(),
        InputSettlement::ReproducedWithoutWitness
    );
    assert_eq!(input.category(), Category::Violation);
    assert_eq!(input.value(), Some(EvaluatedValue::Boolean(false)));
    assert!(input.disagreement().is_none(), "{input:?}");

    let path = write(directory.path(), "declaration.json", &transport);
    let machine = replay(&path, "json");
    let text = String::from_utf8(machine.stdout.clone()).expect("UTF-8");
    assert!(
        text.ends_with('\n') && text.matches('\n').count() == 1,
        "{text}"
    );
    let document = document(&machine);
    assert_eq!(document["operation"], "replay", "{document}");
    assert_eq!(document["last_stage"], "S8", "{document}");
    assert_eq!(document["result"]["kind"], "replayed", "{document}");
    let results = document["result"]["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "{document}");
    assert_eq!(results[0]["arm"], "input", "{document}");
    assert_eq!(
        results[0]["settlement"], "reproduced-without-witness",
        "{document}"
    );
    assert_eq!(results[0]["category"], "violation", "{document}");
    assert_eq!(results[0]["value"], false, "{document}");
    assert_eq!(results[0]["record"], Value::Null, "{document}");

    let output = fsl(&["replay", path.to_str().expect("a UTF-8 path")]);
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("replay: "), "{text}");
    assert_eq!(
        lines.next(),
        Some("result 0: input reproduced-without-witness"),
        "{text}"
    );
    assert_eq!(lines.next(), None, "{text}");
}

/// The comparison is a completed application even when the function returns false.
#[trace("FR-404-AC-2", "FR-290-AC-15")]
#[test]
fn completed_application_replay_is_inconclusive_with_verdicts() {
    use fsl_replay::{DisagreementCause, EvaluatedValue, InputSettlement};

    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let wire = function_request(&package, FunctionClaim::Application);
    assert_cli_package(&wire, &package);
    let input = replay_input(wire);
    assert_eq!(input.settlement(), InputSettlement::Inconclusive);
    assert_eq!(input.value(), Some(EvaluatedValue::Boolean(true)));
    let Some(DisagreementCause::Verdicts { proved, replayed }) = input.disagreement() else {
        panic!("expected disagreement between original and replayed verdicts: {input:?}");
    };
    assert_eq!(proved.category(), Category::Violation);
    assert_eq!(replayed.category(), Category::Success);
}

/// FSL FR-862, FSpec FR-715: a complete replay request over the package
/// `fsl compile` wrote replays, writes the FR-323 `results` document with the
/// input arm's settlement and exits 0; the same request with `clocks` added
/// writes no result.
#[trace("TC-037", "FR-862-AC-1", "FSpec-FR-715-AC-1")]
#[trace("TC-042", "FR-026-AC-1")]
#[trace("FR-290-AC-12", "FR-071-AC-33", "FR-072-AC-1", "FSpec-FR-323-AC-51")]
#[test]
fn a_replay_request_over_a_compiled_package_replays() {
    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let mut request = replay_request(directory.path(), &package);
    let output = replay(&write(directory.path(), "replay.json", &request), "json");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let document = document(&output);
    assert_eq!(document["operation"], "replay", "{document}");
    assert_eq!(document["category"], "success", "{document}");
    assert_eq!(document["result"]["kind"], "replayed", "{document}");
    let results = document["result"]["results"]
        .as_array()
        .expect("a results array");
    assert_eq!(results.len(), 1, "{document}");
    assert_eq!(results[0]["arm"], "input", "{document}");
    assert_eq!(results[0]["category"], "violation", "{document}");
    assert_eq!(
        results[0]["settlement"], "reproduced-without-witness",
        "{document}"
    );

    request["request"]["clocks"] = json!({"plant": {"kind": "timed", "unit": "ms"}});
    assert_request_refusal(
        &replay(&write(directory.path(), "clocks.json", &request), "json"),
        "clocks",
    );
}

/// A valid generic request follows the `Ok` arm of the shared replay `Result`
/// after configured provider startup and emits the reader's typed outcome.
#[trace("FR-026-AC-1", "FR-006-AC-34")]
#[test]
fn generic_replay_projects_the_successful_reader_result_after_provider_start() {
    use fsl_command::command::{replay_with_limits, CommandLimits, RunLimits};
    use fsl_command::outcome_format::outcome_document_bytes;

    let directory = tempfile::tempdir().expect("a test folder");
    let started = directory.path().join("provider-started");
    let config = starting_provider_config(directory.path(), &started);
    let package = compile_package(directory.path());
    let request = write(
        directory.path(),
        "generic-valid.json",
        &replay_request(directory.path(), &package),
    );

    let native = replay_with_limits(&request, RunLimits::default(), &CommandLimits::replay())
        .expect("a valid generic replay returns the successful reader result");
    let native_document = native
        .outcome
        .as_ref()
        .expect("a replay result carries its typed outcome document");
    assert_eq!(native_document.category(), Category::Success);
    let mut expected = outcome_document_bytes(native_document).expect("encode native outcome");
    expected.push(b'\n');

    let output = replay_configured(&request, &config);
    assert_eq!(output.stdout, expected, "{:?}", document(&output));
    assert_eq!(
        output.status.code(),
        Some(i32::from(native_document.category().exit_code())),
        "{output:?}"
    );
    assert_eq!(std::fs::read(&started).unwrap(), b"started");
}

/// FR-026-AC-1: machine mode writes the replay outcome document, carrying the
/// `replayed` result, as one canonical line.
#[trace("TC-042", "FR-026-AC-1")]
#[trace("FR-290-AC-12", "FR-071-AC-33", "FR-072-AC-1", "FSpec-FR-323-AC-51")]
#[test]
fn machine_mode_writes_the_results_document_as_one_line() {
    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let request = write(
        directory.path(),
        "replay.json",
        &replay_request(directory.path(), &package),
    );
    let output = replay(&request, "json");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8(output.stdout.clone()).expect("UTF-8");
    assert!(
        text.ends_with('\n') && text.matches('\n').count() == 1,
        "{text}"
    );
    let document = document(&output);
    assert_eq!(document["operation"], "replay", "{document}");
    assert_eq!(document["category"], "success", "{document}");
    assert_eq!(document["result"]["kind"], "replayed", "{document}");
    assert_eq!(
        document["result"]["results"][0]["arm"], "input",
        "{document}"
    );
    assert_eq!(
        document["result"]["results"][0]["settlement"], "reproduced-without-witness",
        "{document}"
    );
    assert_eq!(
        document["result"]["results"][0]["category"], "violation",
        "{document}"
    );
}

/// FR-026-AC-2: text mode writes the outcome header and one result line per
/// row.
#[trace("TC-042", "FR-026-AC-2")]
#[trace("FR-290-AC-12", "FR-071-AC-33", "FR-072-AC-1", "FSpec-FR-323-AC-51")]
#[test]
fn text_mode_writes_the_header_and_one_result_line() {
    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let request = write(
        directory.path(),
        "replay.json",
        &replay_request(directory.path(), &package),
    );
    let output = fsl(&["replay", request.to_str().expect("a UTF-8 path")]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("UTF-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            "replay: success (exit 0) at stage replay",
            "result 0: input reproduced-without-witness"
        ],
        "{text}"
    );
}

/// FR-026-AC-3 and AC-4 (negative): a refused replay and a request of
/// another format write the refusal header in text mode and no result line.
#[trace("TC-042", "FR-026-AC-3")]
#[trace("TC-042", "FR-026-AC-4")]
#[test]
fn text_mode_refusals_write_no_result_line() {
    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let mut request = replay_request(directory.path(), &package);
    request["request"]["clocks"] = json!({"plant": {"kind": "timed", "unit": "ms"}});
    let clocks = write(directory.path(), "clocks.json", &request);
    let run = write(
        directory.path(),
        "run.json",
        &json!({"format": "native-run/1", "request": {"models": []}}),
    );
    for path in [clocks, run] {
        let output = fsl(&["replay", path.to_str().expect("a UTF-8 path")]);
        assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        assert!(text.starts_with("replay: refusal (exit 20)"), "{text}");
        assert!(
            !text.lines().any(|line| line.starts_with("result ")),
            "{text}"
        );
    }
}

/// A selected observation does not give ClaimFree a source observation.
#[trace("FR-026-AC-3", "FR-071-AC-33", "FSpec-FR-323-AC-51")]
#[test]
fn a_claim_free_source_with_an_observation_refuses_source_unavailable() {
    use fsl_replay_base::request::{InvocationIdentityCause, ReplayRequestRefusal};

    let directory = tempfile::tempdir().expect("a test folder");
    let package = compile_package(directory.path());
    let mut request = claim_free_request(&package);
    request["request"]["observation"] =
        json!({"authority": AUTHORITY, "identity": "unavailable:claim-free-observation"});
    let path = write(directory.path(), "claim-free.json", &request);
    let refusal = fsl_command::command::replay_with_limits(
        &path,
        fsl_command::command::RunLimits::default(),
        &fsl_command::command::CommandLimits::replay(),
    )
    .expect_err("ClaimFree supplies no owner-authored source observation");
    let fsl_command::command::RunCause::Replay(failure) = refusal.cause else {
        panic!("expected the original native replay refusal: {refusal:?}");
    };
    assert!(matches!(
        failure.refusal,
        fsl_replay::ReplayRefusal::Request(ReplayRequestRefusal::ObservationIdentity {
            pointer: "/replay/observation",
            cause: InvocationIdentityCause::SourceUnavailable,
        })
    ));

    let output = replay(&path, "json");
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let document = document(&output);
    assert_eq!(document["operation"], "replay", "{document}");
    assert_eq!(document["category"], "refusal", "{document}");
    assert_eq!(document["result"], Value::Null, "{document}");
    assert_eq!(
        document["diagnostics"][0]["code"], "invalid_runtime_input",
        "{document}"
    );
    assert!(
        document["diagnostics"][0]["message"]
            .as_str()
            .expect("original native refusal")
            .contains("/replay/observation"),
        "{document}"
    );
}

/// An unknown request format refuses with the typed `unknown-format` cause
/// before any provider session starts.
#[trace("FR-026-AC-9")]
#[test]
fn unknown_replay_format_refuses_typed_before_any_provider_starts() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let started = directory.path().join("started");
    let config = starting_provider_config(directory.path(), &started);
    for format in [
        "native-frame-replay/2",
        "native-run/1",
        "native-frame-replay",
    ] {
        let request = write(
            directory.path(),
            "request.json",
            &json!({"format": format, "request": {}, "envelope": {}}),
        );
        let output = replay_configured(&request, &config);
        assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
        assert_eq!(output.status.code(), Some(20), "{output:?}");
        let refusal = document(&output);
        assert_eq!(refusal["category"], "refusal", "{refusal}");
        assert_eq!(refusal["operation"], "replay", "{refusal}");
        assert_eq!(refusal["last_stage"], Value::Null, "{refusal}");
        assert_eq!(refusal["result"], Value::Null, "{refusal}");
        let diagnostics = refusal["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{refusal}");
        assert_eq!(diagnostics[0]["code"], "invalid-request", "{refusal}");
        assert_eq!(diagnostics[0]["cause"], "unknown-format", "{refusal}");
        let message = diagnostics[0]["message"].as_str().expect("message");
        assert!(
            message.contains(&format!("has format `{format}`")),
            "{message}"
        );
        assert!(message.contains("`native-replay/1`"), "{message}");
        assert!(message.contains("`native-frame-replay/1`"), "{message}");
        assert!(
            !started.exists(),
            "an unknown format must not start a provider"
        );
    }
}

#[trace("FR-006-AC-34", "FR-026-AC-6")]
#[test]
fn retained_frame_validates_configuration_without_starting_a_provider_session() {
    let directory = tempfile::tempdir().expect("request directory");
    let started = directory.path().join("provider-started");
    let config = write(
        directory.path(),
        "providers.json",
        &json!({
            "format": "filament.provider-config/v1",
            "providers": [{"path": "/usr/bin/touch", "arguments": [
                started.to_str().expect("UTF-8 marker")
            ]}]
        }),
    );
    let request = write(
        directory.path(),
        "frame.json",
        &json!({
            "format": "native-frame-replay/2", "request": {}, "envelope": {}
        }),
    );
    let output = replay_configured(&request, &config);
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    assert_eq!(
        document(&output)["diagnostics"][0]["code"],
        "invalid-request"
    );
    assert!(
        !started.exists(),
        "retained frame admission must not start a provider"
    );

    let malformed = write(
        directory.path(),
        "malformed-providers.json",
        &json!({
            "format": "filament.provider-config/v1", "providers": [ {} ]
        }),
    );
    let missing = directory.path().join("request-must-not-be-read.json");
    let output = replay_configured(&missing, &malformed);
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let refusal = document(&output);
    assert_eq!(refusal["operation"], "replay", "{refusal}");
    assert_eq!(refusal["category"], "refusal", "{refusal}");
    assert_eq!(refusal["last_stage"], Value::Null, "{refusal}");
    assert_eq!(refusal["result"], Value::Null, "{refusal}");
    assert_eq!(
        refusal["diagnostics"][0]["code"], "invalid-request",
        "{refusal}"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
    let diagnostic = refusal["diagnostics"][0]["message"]
        .as_str()
        .expect("the provider configuration refusal message");
    assert!(
        diagnostic.contains("invalid provider configuration") && diagnostic.contains("path"),
        "{diagnostic}"
    );
    assert!(
        !diagnostic.contains("request-must-not-be-read"),
        "configuration refusal precedes request I/O: {diagnostic}"
    );
    assert!(!started.exists());

    let generic = write(
        directory.path(),
        "generic.json",
        &json!({
            "format": "native-replay/1", "request": {}
        }),
    );
    let config = starting_provider_config(directory.path(), &started);
    let output = replay_configured(&generic, &config);
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    assert_eq!(
        std::fs::read(&started).expect("generic replay starts its configured provider"),
        b"started"
    );
}

/// A constructed, non-Kani Codegen producer pair crosses retained CLI intake and FSL replay
/// without starting the configured provider. Reproduced, crossed-target, and tampered requests
/// share one deterministic fixture.
#[trace("FR-026-AC-5", "FR-026-AC-6", "FR-006-AC-34")]
#[test]
fn retained_frame_cli_dispatch_projects_result_and_keeps_typed_refusal() {
    let directory = tempfile::tempdir().expect("request directory");
    let started = directory.path().join("provider-started");
    let config = write(
        directory.path(),
        "providers.json",
        &json!({
            "format": "filament.provider-config/v1",
            "providers": [{"path": "/usr/bin/touch", "arguments": [
                started.to_str().expect("UTF-8 marker")
            ]}]
        }),
    );
    let harness = frame_capture::forbidden_harness(ProofCeilings {
        memory_bytes: NonZeroU64::new(1_048_576).unwrap(),
        wall_clock: Duration::from_secs(1),
    })
    .expect("current Codegen prepares the native frame harness");
    let values = [5_i64, 0_i64];
    let entries = values
        .iter()
        .map(|value| {
            let bytes = value
                .to_le_bytes()
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!("        // {value}\n        vec![{bytes}],\n")
        })
        .collect::<String>();
    let transcript = format!(
        "/// Test generated for harness `{}`\n\
         /// Check for `assertion`: \"operation `deposit` changed `audit`, which its frame does not modify\"\n\
         #[test]\n\
         fn kani_concrete_playback_check_1() {{\n\
         let concrete_vals: Vec<Vec<u8>> = vec![\n\
         {entries}\
         ];\n\
         kani::concrete_playback_run(concrete_vals, check);\n\
         }}\n",
        harness.identity.harness_path()
    );
    let decode_limits = WitnessDecodeLimits {
        bytes: 1_048_576,
        values: 1_024,
    };
    let (pair, pre, post) =
        frame_capture::forbidden_pair(&harness.identity, &transcript, decode_limits)
            .expect("current Codegen producer creates a retained frame pair");
    assert_eq!(pre, (5, 0));
    assert_eq!(post.1, 1, "forbidden fixture reproduces the audit write");
    let setting = fsl_foundation::Setting::S1InputBytes.name();
    let requested = pair
        .wire
        .stage_limits
        .get(setting)
        .expect("producer records its S1 input bound");
    let input_limit = format!("{setting}={requested}");
    let caller = CallerLimits::default();
    let persist = |wire: &ReplayRequestWire,
                   packet: &fsl_replay_base::witness::WitnessPacket<
        fsl_replay_base::witness::FrameCounterexample,
    >| {
        let storage = filament_exact::StorageBudget::new(
            filament_exact::StorageClass::Retained,
            caller.spine.package.output_bytes,
        );
        frame_replay::persist::persist_producer_pair(
            directory.path(),
            wire,
            packet,
            &caller,
            &storage,
            &Cancel::new(),
        )
        .expect("producer pair persists through the current retained intake")
        .request
    };

    let path = persist(&pair.wire, &pair.packet);
    let original = std::fs::read(&path).expect("original retained input bytes");
    let replay_with_input_limit = |request: &Path, extra_limit: Option<&str>| {
        let mut arguments = vec![
            "replay",
            request.to_str().expect("a UTF-8 path"),
            "--provider-config",
            config.to_str().expect("a UTF-8 config path"),
            "--limit",
            input_limit.as_str(),
        ];
        if let Some(limit) = extra_limit {
            arguments.extend(["--limit", limit]);
        }
        arguments.extend(["--format", "json"]);
        fsl(&arguments)
    };

    let output = replay_with_input_limit(&path, None);
    assert_eq!(output.status.code(), Some(10), "{output:?}");
    let projected = document(&output);
    assert_eq!(projected["operation"], "replay", "{projected}");
    assert_eq!(projected["last_stage"], "S8", "{projected}");
    assert_eq!(projected["category"], "violation", "{projected}");
    assert_eq!(projected["result"]["kind"], "replayed", "{projected}");
    let row = &projected["result"]["results"][0];
    assert_eq!(row["arm"], "witness", "{projected}");
    assert_eq!(
        row["settlement"], "reproduced-with-evaluated-witness",
        "{projected}"
    );
    assert_eq!(row["category"], "violation", "{projected}");
    assert_eq!(row["value"], false, "{projected}");
    assert!(
        !started.exists(),
        "retained dispatch never starts a provider"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        original,
        "CLI preserves original input"
    );

    // The caller's deadline is a command setting, not a retained-replay grant.
    let limited = replay_with_input_limit(&path, Some("evaluation.deadline_ms=59000"));
    assert_eq!(limited.status.code(), Some(10), "{limited:?}");
    assert_eq!(document(&limited)["category"], "violation", "{limited:?}");

    let (refused_pair, _, _) =
        frame_capture::forbidden_pair(&harness.identity, &transcript, decode_limits)
            .expect("same current producer builds the typed-refusal input");
    let mut crossed_wire = refused_pair.wire;
    crossed_wire
        .replay_target
        .members
        .frame_operation
        .as_mut()
        .expect("producer selects frame operation")
        .operation = {
        let bounds = test_bounds();
        let exec = route_exec(&bounds);
        identifier("withdraw", &bounds, exec.storage().budget())
    };
    let crossed_path = persist(&crossed_wire, &refused_pair.packet);
    let refusal_output = replay_with_input_limit(&crossed_path, None);
    assert_eq!(
        refusal_output.status.code(),
        Some(refusal_code()),
        "{refusal_output:?}"
    );
    let refusal = document(&refusal_output);
    assert_eq!(refusal["operation"], "replay", "{refusal}");
    assert_eq!(refusal["category"], "refusal", "{refusal}");
    assert_eq!(refusal["result"], Value::Null, "{refusal}");
    assert_eq!(
        refusal["diagnostics"][0]["cause"], "missing-name",
        "{refusal}"
    );
    assert_eq!(
        refusal["diagnostics"][0]["code"], "missing_declaration",
        "{refusal}"
    );
    assert!(
        refusal["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains(
                "package test:state-frame-twin holds no operation frame Bank::Account::withdraw"
            ),
        "{refusal}"
    );
    assert!(
        !started.exists(),
        "typed refusal also bypasses provider startup"
    );

    let mut tampered_value: Value =
        serde_json::from_slice(&original).expect("built retained request is JSON");
    assert_eq!(
        tampered_value["request"]["replay_target"]["members"]["frame_operation"]["operation"],
        "deposit",
        "{tampered_value}"
    );
    tampered_value["request"]["replay_target"]["members"]["frame_operation"]["operation"] =
        json!("unknown");
    let tampered = serde_json::to_vec(&tampered_value).expect("tampered request remains JSON");
    assert_ne!(
        tampered, original,
        "post-build mutation changes request bytes"
    );
    let tampered_path = path.with_file_name("tampered-request.json");
    std::fs::write(&tampered_path, &tampered).unwrap();
    let tampered_output = replay_with_input_limit(&tampered_path, None);
    assert_eq!(
        tampered_output.status.code(),
        Some(refusal_code()),
        "{tampered_output:?}"
    );
    let tampered_document = document(&tampered_output);
    assert_eq!(
        tampered_document["operation"], "replay",
        "{tampered_document}"
    );
    assert_eq!(
        tampered_document["category"], "refusal",
        "{tampered_document}"
    );
    assert_eq!(
        tampered_document["result"],
        Value::Null,
        "{tampered_document}"
    );
    assert_eq!(
        tampered_document["diagnostics"][0]["cause"], "missing-name",
        "{tampered_document}"
    );
    assert_eq!(
        tampered_document["diagnostics"][0]["code"], "missing_declaration",
        "{tampered_document}"
    );
    assert!(
        tampered_document["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("holds no operation frame Bank::Account::unknown"),
        "{tampered_document}"
    );
    assert!(
        !started.exists(),
        "tampered replay also bypasses provider startup"
    );
}

#[test]
#[trace("FR-006-AC-34")]
fn generic_replay_delegates_unclassifiable_intake_after_configured_provider_start() {
    use fsl_command::command::{
        replay_with_limits, CommandLimits, IntakeLimitKind, RunCause, RunLimits,
    };
    use fsl_command::outcome_format::outcome_document_bytes;

    let directory = tempfile::tempdir().unwrap();
    let started = directory.path().join("provider-started");
    let config = starting_provider_config(directory.path(), &started);
    let missing = directory.path().join("missing.json");
    let malformed = directory.path().join("malformed.json");
    let oversized = directory.path().join("oversized.json");
    std::fs::write(&malformed, br#"{"format":"native-replay/1","request":{"#).unwrap();
    let limits = RunLimits::default();
    let mut bytes = br#"{"format":"native-replay/1","request":{}}"#.to_vec();
    bytes.resize(limits.request_bytes + 1, b' ');
    std::fs::write(&oversized, bytes).unwrap();

    for path in [&missing, &malformed, &oversized] {
        let native = replay_with_limits(path, limits, &CommandLimits::replay())
            .expect_err("the owning replay reader refuses this input");
        assert!(
            match &native.cause {
                RunCause::Io {
                    path: actual,
                    error,
                } => {
                    path == &missing
                        && actual == path
                        && error.kind() == std::io::ErrorKind::NotFound
                }
                RunCause::Json(_) => path == &malformed,
                RunCause::Limit(IntakeLimitKind::RequestBytes { maximum }) => {
                    path == &oversized && *maximum == limits.request_bytes
                }
                _ => false,
            },
            "{path:?}: {native:?}"
        );
        let native_document = native.outcome_document();
        let mut expected = outcome_document_bytes(&native_document).unwrap();
        expected.push(b'\n');

        let output = replay_configured(path, &config);
        assert_eq!(
            output.status.code(),
            Some(i32::from(native_document.category().exit_code()))
        );
        assert_eq!(output.stdout, expected, "{:?}", document(&output));
        assert!(
            !String::from_utf8_lossy(&output.stderr)
                .contains(path.file_name().unwrap().to_str().unwrap()),
            "the request refusal belongs to the outcome document: {output:?}"
        );
        assert_eq!(std::fs::read(&started).unwrap(), b"started", "{path:?}");
        std::fs::remove_file(&started).unwrap();
    }

    let bad_config = write(
        directory.path(),
        "invalid-hello.json",
        &json!({
            "format": "filament.provider-config/v1",
            "providers": [{"path": test_provider_path::executable(), "arguments": [
                "agent-ix/provider/test", "invalid-start-mode", "proved", "-", "-", "-", "-",
                started.to_str().expect("UTF-8 marker")
            ]}]
        }),
    );
    let output = replay_configured(&malformed, &bad_config);
    assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
    let refusal = document(&output);
    assert_eq!(refusal["category"], "refusal", "{refusal}");
    assert_eq!(refusal["result"], Value::Null, "{refusal}");
    let message = refusal["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("process provider") && message.contains("did not register"),
        "{refusal}"
    );
    assert!(!message.contains("malformed.json"), "{refusal}");
    assert_eq!(std::fs::read(&started).unwrap(), b"started");
}

#[test]
#[trace("FR-006-AC-34", "FR-026-AC-6", "FSpec-FR-336-AC-24")]
fn duplicate_retained_formats_refuse_before_configured_provider_start() {
    let directory = tempfile::tempdir().unwrap();
    let started = directory.path().join("provider-started");
    let config = starting_provider_config(directory.path(), &started);
    let request = directory.path().join("ambiguous.json");
    for bytes in [
        br#"{"format":"native-frame-replay/2","format":"native-replay/1"}"#.as_slice(),
        br#"{"format":"native-replay/1","format":"native-frame-replay/2"}"#.as_slice(),
    ] {
        std::fs::write(&request, bytes).unwrap();
        let output = replay_configured(&request, &config);
        assert_eq!(output.status.code(), Some(refusal_code()), "{output:?}");
        let refusal = document(&output);
        let diagnostic = &refusal["diagnostics"][0];
        assert_eq!(diagnostic["code"], "invalid-request", "{refusal}");
        let message = diagnostic["message"].as_str().unwrap();
        assert!(
            message.contains("duplicate object key") && message.contains("format"),
            "{refusal}"
        );
        assert!(
            !started.exists(),
            "ambiguous format must not start a provider"
        );
    }
}
