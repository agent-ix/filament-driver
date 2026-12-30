// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text mode and driver-written messages name what the user wrote: no Rust
//! `Debug` structure, requirement id or raw JSON document.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed fixture or process launch is the test failure report"
)]

use std::path::Path;
use std::process::{Command, Output};

use fsl_foundation::{Source, SourceIdentity};
use fsl_replay::OutcomeDocument;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_spine::spine::{
    check_native_fences, CheckLimits, DependencyInput, NativeFenceRequest,
};
use ix_trace_rs::trace;
use serde_json::{json, Value};

#[path = "../../tests/common/units.rs"]
mod units;

#[path = "common/test_provider_path.rs"]
mod test_provider_path;

const FSL: &str = env!("CARGO_BIN_EXE_fsl");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const COUNTER_MODEL: &str = include_str!("fixtures/analyze-counter.semantic-ir.json");
const COUNTER_START: &str = include_str!("fixtures/analyze-counter-start.json");

fn fsl_in(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(FSL)
        .current_dir(directory)
        .args(arguments)
        .output()
        .expect("run fsl")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn write(directory: &Path, name: &str, contents: &str) {
    std::fs::write(directory.join(name), contents).expect("write fixture");
}

fn write_json(directory: &Path, name: &str, value: &Value) {
    write(
        directory,
        name,
        &serde_json::to_string(value).expect("JSON fixture"),
    );
}

fn source(file: &str) -> Value {
    json!({"file": file, "authority": "test", "identity": format!("test:{file}"),
        "document": "Unit", "formal_revision": 1})
}

fn counter_model() -> Value {
    json!([{"format": "semantic-ir/2.0.0", "source": source("model.json")}])
}

/// The counter model, its start snapshot and `unit` as `unit.fsl`.
fn counter_directory(unit: &str) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(directory.path(), "model.json", COUNTER_MODEL);
    write(directory.path(), "start.json", COUNTER_START);
    write(directory.path(), "unit.fsl", unit);
    directory
}

/// Run `request` in text mode and in machine mode; the exit statuses agree.
fn run_text(directory: &Path, request: &Value) -> (Option<i32>, String) {
    write_json(directory, "request.json", request);
    let text = fsl_in(directory, &["run", "request.json"]);
    let machine = fsl_in(directory, &["run", "request.json", "--format", "json"]);
    assert_eq!(text.status.code(), machine.status.code(), "{text:?}");
    assert!(text.stderr.is_empty(), "{text:?}");
    let document: Value = serde_json::from_slice(&machine.stdout).expect("one JSON document");
    assert!(document.is_object(), "{document}");
    (text.status.code(), stdout(&text))
}

fn assert_no_json_object(text: &str) {
    assert!(!text.contains("{\""), "{text}");
    assert!(text.ends_with('\n'), "{text:?}");
}

/// A requirement id anywhere in the text: `FR-` followed by a digit.
fn names_requirement_id(text: &str) -> bool {
    text.match_indices("FR-").any(|(at, _)| {
        text[at + 3..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_digit())
    })
}

/// A hybrid temporal claim the code generator cannot lower for a runtime
/// monitor settles `unsupported`, exit 21, as any claim the generator cannot
/// emit does; it is not an internal failure. Text and JSON name the claim
/// and target.
#[trace("FSpec-FR-834-AC-6", "FR-002-AC-37")]
#[test]
fn generate_hybrid_item_refusal_is_typed_not_internal() {
    let directory = tank_generate_directory();
    let text = fsl_in(directory.path(), &["generate", "generate.json"]);
    let machine = fsl_in(
        directory.path(),
        &["generate", "generate.json", "--format", "json"],
    );
    assert_eq!(text.status.code(), Some(21), "{text:?}");
    assert_eq!(machine.status.code(), Some(21), "{machine:?}");
    let document: Value = serde_json::from_slice(&machine.stdout).expect("generate document");
    assert_eq!(document["category"], "unsupported", "{document}");
    let item = &document["items"][0];
    assert_eq!(item["category"], "unsupported", "{document}");
    assert_eq!(item["result"], "unsupported", "{document}");
    let diagnostic = &item["diagnostics"][0];
    assert_eq!(diagnostic["code"], "unsupported_projection", "{document}");
    assert_eq!(
        diagnostic["cause"], "unsupported-requested-capability",
        "{document}"
    );
    assert_eq!(diagnostic["details"]["claim"], "AtMostFour", "{document}");
    assert_eq!(
        diagnostic["details"]["target"], "runtime-monitor",
        "{document}"
    );
    let message = diagnostic["message"].as_str().expect("diagnostic message");
    assert!(message.contains("`AtMostFour`"), "{message}");
    assert!(message.contains("`runtime-monitor`"), "{message}");
    assert!(message.contains("temporal window"), "{message}");
    let rendered = stdout(&text);
    assert!(
        rendered.starts_with("0 runtime-monitor unsupported\n"),
        "{rendered}"
    );
    assert!(!rendered.contains("internal-failure"), "{rendered}");
}

/// `tank.fsl`, a hybrid program with temporal claim `AtMostFour`, and
/// `generate.json`, which asks for that claim as a runtime monitor.
fn tank_generate_directory() -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(
        directory.path(),
        "tank.fsl",
        "language \"ix:native\" edition \"1-draft\";\n\
         profile t = \"filament.temporal.infinite-trace/v1\";\n\
         hybrid Tank using t {\n\
         \x20 initial { mode Fill when { level = 0 }; }\n\
         \x20 mode Fill invariant { level >= 0 and level <= 4 }\n\
         \x20   flow { level' = 2; }\n\
         \x20   transition to Fill when { level = 4 } reset { level = 0 };\n\
         }\n\
         temporal AtMostFour using t over (k: Tank) clock \"model-time\" on origin { always [0, 8] holds(k.level <= 4) }\n",
    );
    write_json(
        directory.path(),
        "generate.json",
        &json!({"format": "native-generate/1", "request": {"models": [],
            "program": {"source": source("tank.fsl")},
            "items": [{"claim": "AtMostFour", "kind": "temporal-satisfaction",
                "target": "runtime-monitor"}]}}),
    );
    directory
}

/// A hybrid temporal claim the code generator refuses for a runtime monitor
/// when its checked temporal window is outside the built-in fragment.
#[trace("FR-002-AC-37")]
#[test]
fn generate_refusal_carries_no_requirement_id() {
    let directory = tank_generate_directory();
    let text = fsl_in(directory.path(), &["generate", "generate.json"]);
    let machine = fsl_in(
        directory.path(),
        &["generate", "generate.json", "--format", "json"],
    );
    assert_eq!(text.status.code(), machine.status.code(), "{text:?}");
    let rendered = stdout(&text);
    let diagnostic = rendered
        .lines()
        .find(|line| line.trim_start().starts_with("diagnostic:"))
        .expect("the item's diagnostic line");
    assert!(diagnostic.contains("`AtMostFour`"), "{rendered}");
    assert!(diagnostic.contains("`runtime-monitor`"), "{rendered}");
    assert!(!names_requirement_id(&rendered), "{rendered}");
    assert!(!names_requirement_id(&stdout(&machine)), "{:?}", machine);
}

#[trace("FSpec-FR-834-AC-29", "FR-033-AC-2")]
#[test]
fn generate_runtime_monitor_writes_the_selected_rust_module() {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(
        directory.path(),
        "unit.fsl",
        r#"language "ix:native" edition "1-draft";
profile t = "filament.temporal.infinite-trace/v1";
record Reading { rpm: Int[0, 65535]; brake: Boolean; }
temporal BrakeAt18 using t over (r: Reading) clock "readings" on origin {
    always holds(r.rpm >= 18 implies r.brake)
}
"#,
    );
    write_json(
        directory.path(),
        "generate.json",
        &json!({"format":"native-generate/1","request":{
            "models":[],
            "program":{"source":source("unit.fsl")},
            "items":[{"claim":"BrakeAt18","kind":"temporal-satisfaction","target":"runtime-monitor"}]
        }}),
    );
    let machine = fsl_in(
        directory.path(),
        &[
            "generate",
            "generate.json",
            "--output",
            "out",
            "--format",
            "json",
        ],
    );
    assert_eq!(machine.status.code(), Some(0), "{machine:?}");
    let document: Value = serde_json::from_slice(&machine.stdout).unwrap();
    let artifacts = document["items"][0]["artifacts"].as_array().unwrap();
    let [artifact] = artifacts.as_slice() else {
        panic!("{document}")
    };
    assert_eq!(artifact["kind"], "runtime-monitor", "{artifact}");
    assert_eq!(artifact["identity"], "runtime-monitor-0.rs", "{artifact}");
    let module =
        std::fs::read_to_string(directory.path().join("out/item-000000/artifact-000000")).unwrap();
    assert!(module.contains("pub struct Monitor"), "{module}");
    assert!(module.contains("pub const CLAUSE"), "{module}");
    assert!(module.contains("\"BrakeAt18\""), "{module}");
}

/// `fsl compile` text heads its output with the invoked command, as `run`
/// does; the JSON document keeps its `package` operation.
#[trace("FR-002-AC-13")]
#[test]
fn compile_text_header_names_compile() {
    let directory = Path::new(FIXTURES);
    let success = fsl_in(directory, &["compile", "frontend-compile.json"]);
    assert_eq!(success.status.code(), Some(0), "{success:?}");
    let text = stdout(&success);
    assert!(
        text.starts_with("compile: success (exit 0) at stage packaging\n"),
        "{text}"
    );
    let refused = fsl_in(directory, &["compile", "frontend-compile-refused.json"]);
    assert_eq!(refused.status.code(), Some(20), "{refused:?}");
    let text = stdout(&refused);
    assert!(
        text.starts_with("compile: refusal (exit 20) at stage syntax\n"),
        "{text}"
    );
    let machine = fsl_in(
        directory,
        &["compile", "frontend-compile.json", "--format", "json"],
    );
    let document: Value = serde_json::from_slice(&machine.stdout).expect("compile document");
    assert_eq!(document["operation"], "package");
}

/// An `items` request writes one line per item, its value in source form.
#[trace("FR-002-AC-35")]
#[test]
fn run_text_mode_renders_items() {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(
        directory.path(),
        "calls.fsl",
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         function IdInt using v(a: Integer): Integer pure { a }\n",
    );
    let call = |function: &str, arguments: Value| json!({"call": {"function": function, "arguments": arguments}});
    let request = json!({"format": "native-run/1", "request": {"models": [],
    "program": {"source": source("calls.fsl")},
    "items": {"selections": [
        call("IdInt", json!([{"parameter": "a",
            "value": {"type": "integer", "value": "3"}}])),
        call("Nope", json!([])),
    ]}}});
    let (code, text) = run_text(directory.path(), &request);
    assert_eq!(code, Some(20), "{text}");
    assert_eq!(
        text,
        "run: refusal (exit 20)\n\
         item 0: completed IdInt = 3\n\
         item 1: refused missing_declaration: no function named Nope is declared\n"
    );
    assert_no_json_object(&text);
}

/// A `synthesis` request writes the plan's status, objective and steps.
#[trace("FR-002-AC-35")]
#[test]
fn run_text_mode_renders_synthesis() {
    let directory = counter_directory(
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.model.complete/v1\";\n\
         model M = \"test/counter\";\n\
         pre CanInc using v on M::Counter::inc { self.value < 3 }\n\
         post Inc using v on M::Counter::inc { self.value - pre(self.value) = 1 }\n\
         type Steps = Int[0, 3];\n\
         synthesis ReachTwo using v grammar M::Counter domain Steps satisfies {\n\
         \x20 forall(c in ReachTwo.final.counters : c.value = 2)\n\
         };\n",
    );
    let request = json!({"format": "native-run/1", "request": {"models": counter_model(),
        "program": {"source": source("unit.fsl")},
        "synthesis": {"declaration": "ReachTwo", "initial": "start.json", "policy": []}}});
    let (code, text) = run_text(directory.path(), &request);
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(
        text,
        "run: success (exit 0)\n\
         synthesis ReachTwo: optimal (certified)\n\
         \x20 objective: minimize length = 2\n\
         \x20 explored: 4 states\n\
         \x20 step 0: a.inc()\n\
         \x20 step 1: a.inc()\n\
         \x20 replay: reproduced (2 steps)\n"
    );
    assert_no_json_object(&text);
}

/// A `verification_plan` request writes the plan's status and each step.
#[trace("FR-002-AC-35")]
#[test]
fn run_text_mode_renders_verification_plan() {
    let unit = include_str!("fixtures/analyze-counter.fsl")
        .replace("filament.value.complete/v1", "filament.model.complete/v1");
    let directory = counter_directory(&format!(
        "{unit}\nverify Release using v {{ check safe claim Bounded method model_check domain M::Counter bound 2; }}\n"
    ));
    let request = json!({"format": "native-run/1", "request": {"models": counter_model(),
        "program": {"source": source("unit.fsl")},
        "requirements": {"backend": "en-1"},
        "verification_plan": {"plan": "Release", "initial": "start.json"}}});
    let (code, text) = run_text(directory.path(), &request);
    assert_eq!(code, Some(22), "{text}");
    assert_eq!(
        text,
        "run: incomplete (exit 22)\n\
         plan Release: incomplete\n\
         \x20 step safe: inconclusive (model_check) bound-reached depth=2\n"
    );
    assert_no_json_object(&text);
}

/// A refuted model-based test writes its counts, coverage, counterexample
/// assignment and retained shrink, not the record's JSON.
#[trace("FR-002-AC-35")]
#[test]
fn run_text_mode_renders_model_based_test() {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(
        directory.path(),
        "unit.fsl",
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.value.complete/v1\";\n\
         predicate Small using v(x: Int[0, 9]): Boolean { x < 5 }\n",
    );
    let request = json!({"format": "native-run/1", "request": {"models": [],
        "program": {"source": source("unit.fsl")},
        "model_based_test": {"clause": "Small", "seed": 7, "max_cases": 20}}});
    let (code, text) = run_text(directory.path(), &request);
    assert_eq!(code, Some(10), "{text}");
    assert_eq!(
        text,
        "run: violation (exit 10)\n\
         model-based test Small: refuted checking=not-checked\n\
         \x20 cases: 3 generated, 1 passed, 1 failed, 1 discarded\n\
         \x20 discarded domain-refusal: 1 (first case 0)\n\
         \x20 checks: 2 evaluated\n\
         \x20 partitions: partial, 1 uncovered not-generated\n\
         \x20 counterexample: x = 5\n\
         \x20 retained: predicate-false, 1-minimal, replay reproduced\n"
    );
    assert_no_json_object(&text);
}

/// A TL lowering writes the clause, disposition and correspondence, then the
/// lowered formula and atoms, or the dimensions it is unsupported in.
#[trace("FR-002-AC-35")]
#[test]
fn run_text_mode_renders_tl_lowering() {
    let directory = tempfile::tempdir().expect("fixture directory");
    write(
        directory.path(),
        "lower.fsl",
        "language \"ix:native\" edition \"1-draft\";\n\
         profile t = \"filament.temporal.event-position.false-extension/v1\";\n\
         record Loading { level: Int[0, 10]; }\n\
         temporal BoundedLoading using t over (p: Loading) clock \"steps\" on origin {\n\
         \x20 always[0,2] holds(p.level <= 6)\n\
         }\n",
    );
    let request = |correspondence: &str| {
        json!({"format": "native-run/1", "request": {"models": [],
            "program": {"source": source("lower.fsl")},
            "clocks": {"steps": {"kind": "event_position", "sequence_authority": "steps"}},
            "tl_lowering": {"clause": "BoundedLoading", "correspondence": correspondence}}})
    };
    let (code, text) = run_text(directory.path(), &request("mltl.closed-trace/v1"));
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(
        text,
        "run: success (exit 0)\n\
         lowering BoundedLoading: supported under mltl.closed-trace/v1\n\
         \x20 formula: G[0,2] p0\n\
         \x20 atom p0: holds(p.level <= 6)\n\
         \x20 classification: mltl.closed-trace/v1 bounded-future\n"
    );
    let (code, text) = run_text(directory.path(), &request("mltl.infinite-trace/v1"));
    assert_eq!(code, Some(21), "{text}");
    assert_eq!(
        text,
        "run: unsupported (exit 21)\n\
         lowering BoundedLoading: unsupported under mltl.infinite-trace/v1 \
         (classified mltl.closed-trace/v1)\n\
         \x20 dimensions: profile\n"
    );
    assert_no_json_object(&text);
}

/// A claim the code generator settles as unsupported for a target: the
/// item's diagnostic names the claim, the target and the settled cause.
#[trace("FR-002-AC-37")]
#[test]
fn generate_disposition_carries_no_requirement_id() {
    let directory = counter_directory(include_str!("fixtures/analyze-counter.fsl"));
    write_json(
        directory.path(),
        "generate.json",
        &json!({"format": "native-generate/1", "request": {"models": counter_model(),
            "program": {"source": source("unit.fsl")},
            "items": [{"claim": "Bounded", "kind": "temporal-satisfaction",
                "target": "runtime-monitor"}]}}),
    );
    let text = fsl_in(directory.path(), &["generate", "generate.json"]);
    let machine = fsl_in(
        directory.path(),
        &["generate", "generate.json", "--format", "json"],
    );
    assert_eq!(text.status.code(), Some(21), "{text:?}");
    assert_eq!(text.status.code(), machine.status.code(), "{text:?}");
    let rendered = stdout(&text);
    let diagnostic = rendered
        .lines()
        .find(|line| line.trim_start().starts_with("diagnostic:"))
        .expect("the item's diagnostic line");
    assert_eq!(
        diagnostic,
        "  diagnostic: unsupported_projection/unsupported-requested-capability: \
         the code generator cannot emit claim `Bounded` for target `runtime-monitor` \
         because it uses a model-object or other non-record subject",
        "{rendered}"
    );
    assert!(!names_requirement_id(&rendered), "{rendered}");
    assert!(!names_requirement_id(&stdout(&machine)), "{machine:?}");
}

/// A workload operation with no post condition gives EN-5's `not-markov`
/// cause; its text names the transition and post-state count only.
#[trace("FR-022-AC-16")]
#[test]
fn analyze_text_renders_not_markov_cause() {
    let directory = counter_directory(
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.model.complete/v1\";\n\
         profile ev = \"filament.temporal.event-position.false-extension/v1\";\n\
         model M = \"test/counter\";\n\
         pre CanInc using v on M::Counter::inc { self.value < 3 }\n\
         workload Counting on M {\n\
         \x20 weight M::Counter::inc = 1;\n\
         }\n\
         probabilistic RarelyThree using ev on M over (c: M::Counter) under Counting on origin {\n\
         \x20 probability <= 0.5 [ eventually[0,4] holds(c.value = 3) ]\n\
         }\n",
    );
    write_json(
        directory.path(),
        "analyze.json",
        &json!({"format": "native-analyze/1", "request": {"models": counter_model(),
            "program": {"source": source("unit.fsl")},
            "documents": [{"file": "start.json"}],
            "items": [{"claim": "RarelyThree", "probabilistic": {"evidence": "exact"}}]}}),
    );
    let text = fsl_in(directory.path(), &["analyze", "analyze.json"]);
    let machine = fsl_in(
        directory.path(),
        &["analyze", "analyze.json", "--format", "json"],
    );
    assert_eq!(text.status.code(), machine.status.code(), "{text:?}");
    let document: Value = serde_json::from_slice(&machine.stdout).expect("analyze document");
    assert_eq!(
        document["items"][0]["record"]["cause"]["kind"],
        "not-markov"
    );
    let rendered = stdout(&text);
    let line = rendered.lines().next().expect("item line");
    assert!(
        line.starts_with(
            "0 RarelyThree unsupported not-markov post_state_count=4 transition=a.inc() backend=en-5"
        ),
        "{line}"
    );
    for leaked in ["post_states", "\"state\"", "\"key\"", "eyJ"] {
        assert!(!rendered.contains(leaked), "{leaked}: {rendered}");
    }
}

/// A Markdown document over the extraction line limit is FSL's native-fence
/// failure document, not a `Debug` rendering of the stage failure.
#[trace("FR-002-AC-36")]
#[test]
fn check_markdown_limit_message_carries_no_debug() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let document = format!("# Doc\n\n```ix:native\nrule\n```\n{}", "\n".repeat(4100));
    write(directory.path(), "lines.md", &document);
    let arguments = ["check", "--markdown", "test", "test:doc", "lines.md"];
    let text = fsl_in(directory.path(), &arguments);
    let machine = fsl_in(
        directory.path(),
        &[&arguments[..], &["--format", "json"]].concat(),
    );
    assert_eq!(text.status.code(), Some(22), "{text:?}");
    assert_eq!(machine.status.code(), Some(22), "{machine:?}");

    let Ok(original) = Source::read_typed(
        SourceIdentity::new("test", "test:doc"),
        "lines.md",
        document.as_bytes(),
        SpineLimits::default().source.source_bytes,
    ) else {
        panic!("the document is a readable source");
    };
    let packages = fsl_model_intake::ModelPackageInput::new();
    let dependencies = DependencyInput::default();
    let request = NativeFenceRequest {
        original: &original,
        packages: &packages,
        dependencies: &dependencies,
        extensions: None,
        integer_division: None,
    };
    let owner = units::RequestOwner::generous();
    let context = fsl_replay_spine::route::route_ctx_with_owner(
        &owner.bounds,
        owner.storage.clone(),
        &owner.cancel,
    );
    let Err(failure) = check_native_fences::<fsl_package_write::UseEmissionBudget>(
        &request,
        CheckLimits::default(),
        &context,
    ) else {
        panic!("the extraction line limit refuses the document");
    };
    let expected: Value = serde_json::from_slice(
        &fsl_command::outcome_format::outcome_document_bytes(
            &OutcomeDocument::from_native_fence_failure(&failure),
        )
        .expect("outcome bytes"),
    )
    .expect("outcome JSON");
    let actual: Value = serde_json::from_slice(&machine.stdout).expect("check document");
    assert_eq!(actual, expected);

    for output in [stdout(&text), stdout(&machine)] {
        for leaked in ["Refused(", "Extraction(", "Diagnostic {"] {
            assert!(!output.contains(leaked), "{leaked}: {output}");
        }
        assert!(output.contains("extraction line limit"), "{output}");
    }
}

/// `fsl generate` for target `runtime-monitor` with the built-in registry:
/// the generator refuses the checked window, naming kind, target and its
/// built-in producer at the claim's checked node. It exits 21 and leaves an
/// empty output directory. Neither rendering names a requirement id.
#[trace("FSpec-FR-834-AC-6", "FSpec-FR-834-AC-14")]
#[test]
fn generate_runtime_monitor_refusal_is_located_at_the_claim() {
    let directory = counter_directory(include_str!("fixtures/analyze-counter.fsl"));
    write_json(
        directory.path(),
        "generate.json",
        &json!({"format": "native-generate/1", "request": {"models": counter_model(),
            "program": {"source": source("unit.fsl")},
            "items": [{"claim": "Bounded", "kind": "temporal-satisfaction",
                "target": "runtime-monitor"}]}}),
    );
    let machine = fsl_in(
        directory.path(),
        &[
            "generate",
            "generate.json",
            "--format",
            "json",
            "--output",
            "out",
        ],
    );
    assert_eq!(machine.status.code(), Some(21), "{machine:?}");
    let document: Value = serde_json::from_slice(&machine.stdout).expect("generate document");
    let item = &document["items"][0];
    assert_eq!(item["result"], "unsupported", "{document}");
    assert_eq!(item["target"], "runtime-monitor", "{document}");
    assert_eq!(item["artifacts"], json!([]), "{document}");
    assert_eq!(document["artifacts"], json!([]), "{document}");
    let diagnostic = &item["diagnostics"][0];
    assert_eq!(diagnostic["code"], "unsupported_projection", "{document}");
    assert_eq!(
        diagnostic["cause"], "unsupported-requested-capability",
        "{document}"
    );
    assert_eq!(
        diagnostic["details"]["kind"], "temporal-satisfaction",
        "{document}"
    );
    assert_eq!(
        diagnostic["details"]["backend"], "runtime-monitor",
        "{document}"
    );
    let bounded = counter_claim_occurrence(directory.path(), "Bounded");
    let below_three = counter_claim_occurrence(directory.path(), "BelowThree");
    assert_ne!(bounded, below_three);
    assert_eq!(
        diagnostic["locus"],
        json!({"kind": "occurrence", "occurrence": bounded}),
        "{document}"
    );
    let output = directory.path().join("out");
    assert!(output.is_dir(), "{document}");
    assert_eq!(std::fs::read_dir(&output).expect("read output").count(), 0);
    assert!(!names_requirement_id(&stdout(&machine)), "{machine:?}");
    let text = fsl_in(directory.path(), &["generate", "generate.json"]);
    assert_eq!(text.status.code(), Some(21), "{text:?}");
    assert!(!names_requirement_id(&stdout(&text)), "{text:?}");
}

/// The checked-node occurrence of the counter's temporal claim `claim`,
/// read from a checked package compiled from the same source and model.
fn counter_claim_occurrence(directory: &Path, claim: &str) -> String {
    let handoff = format!("handoff-{claim}");
    write_json(
        directory,
        "compile.json",
        &json!({"format": "native-compile/1", "request": {"models": counter_model(),
            "program": {"source": source("unit.fsl")},
            "handoff": {"directory": handoff, "package_name": "test:unit.fsl",
                "native_join": {"storage": 16_777_216_u64}}}}),
    );
    fsl_command::command::compile(&fsl_command::command::CompileRequest::new(
        &directory.join("compile.json"),
    ))
    .expect("the counter compiles to a checked package");
    let admitted = fsl_command::checked_handoff::compile(&directory.join(&handoff))
        .expect("the emitted handoff strictly reads back");
    let owner = units::RequestOwner::generous();
    let rows = fsl_command::command::GeneratePackageRequirementRows::new(
        admitted.admitted(),
        &owner.bounds,
        &owner.storage,
    );
    let context = rows
        .claim_context(claim)
        .expect("the claim resolves in the package");
    let occurrence = context.occurrence();
    let node = fsl_foundation::node_wire::node_key_to_json(
        occurrence.node(),
        &owner.bounds,
        &owner.storage,
    )
    .expect("the checked node fits the request bounds");
    json!({
        "node": node.to_string(),
        "role": occurrence.origin().role().as_str(),
        "ordinal": occurrence.origin().ordinal(),
    })
    .to_string()
}

/// Every string a JSON document holds, one per line.
fn document_strings(value: &Value, strings: &mut String) {
    match value {
        Value::String(text) => {
            strings.push_str(text);
            strings.push('\n');
        }
        Value::Array(values) => values
            .iter()
            .for_each(|value| document_strings(value, strings)),
        Value::Object(members) => members
            .values()
            .for_each(|value| document_strings(value, strings)),
        _ => {}
    }
}

/// The text the run wrote for the user: text-mode stdout as written, a
/// machine document's strings, and stderr.
fn user_text(output: &Output) -> String {
    let mut written = String::from_utf8_lossy(&output.stderr).into_owned();
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(document) => document_strings(&document, &mut written),
        Err(_) => written.push_str(&stdout(output)),
    }
    written
}

/// [`user_text`] holds no requirement id and no Rust `Debug` structure.
fn assert_provider_prose(output: &Output) {
    let written = user_text(output);
    assert!(!names_requirement_id(&written), "{written}");
    for leaked in ["FR-", "{", "Some(", "Start(", "Spawn", "Os {"] {
        assert!(!written.contains(leaked), "{leaked}: {written}");
    }
}

/// `program analyze --provider-config` over `providers` in text mode and in
/// machine mode; the exit statuses agree and each is 20.
fn analyze_with_providers(program: &Path, directory: &Path, providers: &Value) -> [Output; 2] {
    write_json(
        directory,
        "providers.json",
        &json!({"format": "filament.provider-config/v1", "providers": providers}),
    );
    write_json(
        directory,
        "analyze.json",
        &json!({"format": "native-analyze/1", "request": {"models": counter_model(),
            "program": {"source": source("unit.fsl")},
            "documents": [{"file": "start.json"}],
            "items": [{"claim": "CanInc"}]}}),
    );
    let run = |format: &[&str]| {
        Command::new(program)
            .current_dir(directory)
            .args([
                "analyze",
                "analyze.json",
                "--provider-config",
                "providers.json",
            ])
            .args(format)
            .output()
            .expect("run fsl")
    };
    let text = run(&[]);
    let machine = run(&["--format", "json"]);
    assert_eq!(text.status.code(), Some(20), "{text:?}");
    assert_eq!(machine.status.code(), Some(20), "{machine:?}");
    [text, machine]
}

/// A configured process provider that does not start, or whose hello is
/// refused, is refused before negotiation with a message naming the
/// provider path and what went wrong: the file that could not be started
/// and the operating system's reason, or FSL's registration refusal of its
/// hello. No message holds a requirement id or
/// a Rust `Debug` structure.
#[trace("TC-028", "FR-006-AC-27")]
#[test]
fn provider_messages_carry_no_requirement_id_or_debug() {
    let directory = counter_directory(
        "language \"ix:native\" edition \"1-draft\";\n\
         profile v = \"filament.model.complete/v1\";\n\
         model M = \"test/counter\";\n\
         pre CanInc using v on M::Counter::inc { self.value < 3 }\n",
    );
    let provider = test_provider_path::executable();
    let fsl = Path::new(FSL);
    let check = |program: &Path, providers: &Value, expected: &str| {
        for output in analyze_with_providers(program, directory.path(), providers) {
            assert!(
                user_text(&output).contains(expected),
                "{expected}: {output:?}"
            );
            assert_provider_prose(&output);
        }
    };

    // An `fsl` installed without its resource-limit launcher (Unix) cannot
    // start any provider; the message names the launcher it looked for.
    #[cfg(unix)]
    {
        // A hard link beside the build keeps the large binary uncopied.
        let installed = tempfile::tempdir_in(fsl.parent().expect("build directory"))
            .expect("install directory");
        let lonely = installed.path().join("fsl");
        if std::fs::hard_link(fsl, &lonely).is_err() {
            std::fs::copy(fsl, &lonely).expect("install fsl alone");
        }
        let launcher = installed.path().join("fsl-plugin-launch");
        check(
            &lonely,
            &json!([{"path": provider, "arguments": ["fsl.test-process-provider", "unbounded", "proved"]}]),
            &format!(
                "process provider `{}` did not start: its launcher `{}` could not be \
                 started: {}",
                provider.display(),
                launcher.display(),
                std::io::Error::from_raw_os_error(2)
            ),
        );
    }

    // The launcher starts, but the configured file is no program: the
    // launcher's exec fails, and the message gives the OS reason.
    #[cfg(unix)]
    {
        let unlaunchable = directory.path().join("not-executable");
        write(directory.path(), "not-executable", "not a program\n");
        check(
            fsl,
            &json!([{"path": unlaunchable}]),
            &format!(
                "process provider `{}` did not start: {}",
                unlaunchable.display(),
                std::io::Error::from_raw_os_error(13)
            ),
        );
    }

    check(
        fsl,
        &json!([{"path": provider,
            "arguments": ["fsl.test-process-provider", "eventually", "proved"]}]),
        &format!(
            "process provider `{}` did not register: its hello was refused: \
             invalid_capability/unknown-mode: registration of \
             fsl.test-process-provider refused",
            provider.display()
        ),
    );
}
