// SPDX-License-Identifier: AGPL-3.0-or-later
//! `fsl analyze` over an assume-guarantee composition, which FSL's native
//! `fsl-composition` backend settles: machine mode carries FSL's discharge
//! record, cause, replay and interface mismatch, and text mode prints them
//! by declared names.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed fixture or process launch is the test failure report"
)]

use std::path::Path;
use std::process::{Command, Output};

use ix_trace_rs::trace;
use serde_json::{json, Value};

const FSL: &str = env!("CARGO_BIN_EXE_fsl");
const COUNTER_MODEL: &str = include_str!("fixtures/analyze-counter.semantic-ir.json");
const COUNTER_START: &str = include_str!("fixtures/analyze-counter-start.json");
const PROGRAM: &str = include_str!("fixtures/composition/program.fsl");
const COMPONENTS: [(&str, &str); 3] = [
    ("part-a", include_str!("fixtures/composition/part-a.fsl")),
    ("part-b", include_str!("fixtures/composition/part-b.fsl")),
    ("part-g", include_str!("fixtures/composition/part-g.fsl")),
];

/// One `fsl analyze` of the composition `name`: the exit status, the text
/// output and the machine-mode document.
struct Analysis {
    exit: Option<i32>,
    text: String,
    document: Value,
}

impl Analysis {
    fn item(&self, index: usize) -> &Value {
        &self.document["items"][index]
    }

    /// The text lines of item `index`: its item line and the indented lines
    /// after it.
    fn item_lines(&self, index: usize) -> Vec<&str> {
        let start = format!("{index} ");
        self.text
            .lines()
            .skip_while(|line| !line.starts_with(&start))
            .enumerate()
            .take_while(|(at, line)| *at == 0 || line.starts_with("  "))
            .map(|(_, line)| line)
            .collect()
    }
}

fn source(file: &str, identity: &str, document: &str) -> Value {
    json!({"file": file, "authority": "test", "identity": identity,
        "document": document, "formal_revision": 1})
}

/// Run the request selecting the composition `name` in text and machine
/// mode; both exit alike and write nothing to stderr.
fn analyze(name: &str) -> Analysis {
    let directory = tempfile::tempdir().expect("fixture directory");
    let path = directory.path();
    write(path, "model.json", COUNTER_MODEL);
    write(path, "start.json", COUNTER_START);
    write(path, "program.fsl", PROGRAM);
    let mut libraries = Vec::new();
    for (component, text) in COMPONENTS {
        let file = format!("{component}.fsl");
        write(path, &file, text);
        libraries.push(json!({
            "identity": format!("test/{component}"),
            "source": source(&file, &file, "Component"),
        }));
    }
    let request = json!({"format": "native-analyze/1", "request": {
        "program": {"source": source("program.fsl", "analyze-unit", "AnalyzeUnit")},
        "models": [{"format": "semantic-ir/2.0.0",
            "source": source("model.json", "counter-model", "Counter")}],
        "documents": [{"file": "start.json"}],
        "invocation": {"authority": "test", "identity": "analyze",
            "revision_namespace": "test", "revision": "1"},
        "libraries": libraries,
        "items": [{"claim": name, "kind": "composition"}],
    }});
    write(path, "request.json", &request.to_string());
    let text = fsl(path, &["analyze", "request.json"]);
    let machine = fsl(path, &["analyze", "request.json", "--format", "json"]);
    assert_eq!(text.status.code(), machine.status.code(), "{text:?}");
    assert!(text.stderr.is_empty(), "{text:?}");
    assert!(machine.stderr.is_empty(), "{machine:?}");
    Analysis {
        exit: text.status.code(),
        text: String::from_utf8(text.stdout).expect("text is UTF-8"),
        document: serde_json::from_slice(&machine.stdout).expect("one JSON document"),
    }
}

fn fsl(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(FSL)
        .current_dir(directory)
        .args(arguments)
        .output()
        .expect("run fsl")
}

fn write(directory: &Path, name: &str, contents: &str) {
    std::fs::write(directory.join(name), contents).expect("write fixture");
}

fn text_of<'a>(value: &'a Value, at: &str) -> &'a str {
    value
        .pointer(at)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("a string at {at} in {value}"))
}

/// The composition item settled by the native backend, not by a provider.
fn assert_native(analysis: &Analysis, label: &str) {
    let item = analysis.item(0);
    assert_eq!(item["request"]["kind"], "composition", "{item}");
    assert_eq!(item["record"]["backend"], "fsl-composition", "{item}");
    assert_eq!(item["record"]["result"], label, "{item}");
}

/// The `discharge` line and the slot 0 line, `PA::Bounded`'s premise item,
/// as the document's discharge record gives them.
fn discharge_head(analysis: &Analysis, fairness: &str) -> [String; 2] {
    let discharge = &analysis.item(0)["discharge"];
    let entry = &discharge["discharges"][0];
    [
        format!(
            "  discharge rule=assume-guarantee run={} order=0,1{fairness}",
            text_of(discharge, "/run/digest")
        ),
        format!(
            "  slot 0 Bounded (test/part-a): premise item 1 assumptions=- used=- certificate={} documents=start@{}",
            text_of(entry, "/certificate"),
            text_of(entry, "/documents/0/digest")
        ),
    ]
}

/// No composition line holds a JSON object.
fn assert_declared_names(lines: &[&str]) {
    for line in &lines[1..] {
        assert!(!line.contains('{'), "{line}");
    }
}

/// A proved composition writes FSL's discharge record unchanged in machine
/// mode and prints it slot by slot in text mode.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn a_proved_composition_prints_its_discharge_record() {
    let analysis = analyze("SysAGRely");
    assert_eq!(analysis.exit, Some(0), "{}", analysis.text);
    assert_native(&analysis, "proved");
    let item = analysis.item(0);
    assert_eq!(item["record"]["certification"], "uncertified", "{item}");
    let discharge = &item["discharge"];
    assert_eq!(discharge["rule"], "assume-guarantee", "{item}");
    assert_eq!(discharge["order"], json!([0, 1]), "{item}");
    assert_eq!(discharge["fairness"], json!([]), "{item}");
    assert_eq!(discharge["environment"], json!([]), "{item}");
    assert!(text_of(discharge, "/run/digest").starts_with("sha256:"));
    let capped = &discharge["discharges"][1];
    assert_eq!(capped["premise"]["request_index"], 2, "{item}");
    assert_eq!(capped["assumptions"], json!([0]), "{item}");
    assert_eq!(capped["assumptions_used"], json!([]), "{item}");
    assert_eq!(discharge["discharges"][2]["role"], "rely", "{item}");
    assert!(item.get("conditional_on").is_none(), "{item}");

    let lines = analysis.item_lines(0);
    assert!(
        lines[0]
            .starts_with("0 SysAGRely proved backend=fsl-composition certification=uncertified"),
        "{}",
        analysis.text
    );
    let [head, bounded] = discharge_head(&analysis, "");
    let capped_line = format!(
        "  slot 1 Capped (test/part-b): premise item 2 assumptions=0 used=- certificate={} documents=start@{}",
        text_of(capped, "/certificate"),
        text_of(capped, "/documents/0/digest")
    );
    assert_eq!(
        lines[1..],
        [
            head.as_str(),
            bounded.as_str(),
            capped_line.as_str(),
            "  slot 2 rely PB::Capped on PA::Bounded by slot 0",
        ],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
    assert_eq!(analysis.text.lines().last(), Some("success"));
}

/// A premise whose refutation is not real leaves the composition
/// `inconclusive`, `premise-unproved`, naming the slot that did not prove.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn an_unproved_premise_names_its_slot() {
    let analysis = analyze("SysAGFair");
    assert_eq!(analysis.exit, Some(22), "{}", analysis.text);
    assert_native(&analysis, "inconclusive");
    let item = analysis.item(0);
    assert_eq!(
        item["record"]["cause"],
        json!({"kind": "premise-unproved", "premise": 1, "result": "refuted"}),
        "{item}"
    );
    assert_eq!(item["discharge"]["fairness"][0]["kind"], "weak", "{item}");
    assert_eq!(analysis.item(2)["claim_name"], "Grows", "{item}");
    assert_eq!(analysis.item(2)["record"]["result"], "refuted", "{item}");

    let lines = analysis.item_lines(0);
    assert!(
        lines[0].starts_with(
            "0 SysAGFair inconclusive premise-unproved premise=1 result=refuted backend=fsl-composition"
        ),
        "{}",
        analysis.text
    );
    let [head, bounded] = discharge_head(&analysis, " fairness=weak each Counter::inc");
    assert_eq!(
        lines[1..],
        [
            head.as_str(),
            bounded.as_str(),
            "  premise slot 1 Grows (test/part-g): refuted",
        ],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
}

/// A real component refutation refutes the composition with that
/// component's counterexample, which replays.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn a_refuted_composition_prints_its_counterexample_and_replay() {
    let analysis = analyze("SysAGLive");
    assert_eq!(analysis.exit, Some(10), "{}", analysis.text);
    assert_native(&analysis, "refuted");
    let item = analysis.item(0);
    assert_eq!(
        item["replay"],
        json!({"target": {"state_clause": "Grows"}, "reproduced": true}),
        "{item}"
    );
    assert_eq!(
        item["counterexample"],
        analysis.item(2)["counterexample"],
        "{item}"
    );
    assert!(item["discharge"].is_object(), "{item}");

    let lines = analysis.item_lines(0);
    assert!(
        lines[0].starts_with("0 SysAGLive refuted backend=fsl-composition"),
        "{}",
        analysis.text
    );
    let [head, bounded] = discharge_head(&analysis, "");
    assert_eq!(
        lines[1..],
        [
            head.as_str(),
            bounded.as_str(),
            "  counterexample prefix=- loop=a.inc()",
            "  replay Grows reproduced=true",
        ],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
    assert_eq!(analysis.text.lines().last(), Some("violation"));
}

/// A `rely` on a guarantee no component declares is a declared interface
/// mismatch: refuted with FSL's `interface-mismatch` witness and no
/// discharge record.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn an_interface_mismatch_prints_the_slot_that_needs_the_peer() {
    let analysis = analyze("SysAbsent");
    assert_eq!(analysis.exit, Some(10), "{}", analysis.text);
    assert_native(&analysis, "refuted");
    let item = analysis.item(0);
    let mismatch = &item["counterexample"]["counterexample"];
    assert_eq!(mismatch["type"], "interface-mismatch", "{item}");
    assert_eq!(mismatch["component"], "PA", "{item}");
    assert_eq!(mismatch["premise"], 1, "{item}");
    assert_eq!(mismatch["reason"], "absent", "{item}");
    assert_eq!(mismatch["interface"]["package"], "test/part-a", "{item}");
    assert!(item.get("discharge").is_none(), "{item}");
    assert!(item.get("replay").is_none(), "{item}");

    let lines = analysis.item_lines(0);
    assert!(
        lines[0].starts_with("0 SysAbsent refuted backend=fsl-composition"),
        "{}",
        analysis.text
    );
    assert_eq!(
        lines[1..],
        ["  interface mismatch slot 1 rely PB::Capped on PA::Bounded: component PA interface PA::Bounded absent"],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
}

/// A guarantee that needs fairness is discharged by the constraint the
/// composition supplies, printed by its declared operation.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn a_fairness_slot_prints_the_supplied_constraint_that_discharges_it() {
    let analysis = analyze("SysFenced");
    assert_eq!(analysis.exit, Some(0), "{}", analysis.text);
    assert_native(&analysis, "proved");
    let item = analysis.item(0);
    let fairness = &item["discharge"]["discharges"][3];
    assert_eq!(fairness["role"], "fairness", "{item}");
    assert_eq!(fairness["slot"], 3, "{item}");
    assert_eq!(
        fairness["by"]["supplies"], item["discharge"]["fairness"][0],
        "{item}"
    );

    let lines = analysis.item_lines(0);
    assert_eq!(
        lines[4..],
        [
            "  slot 2 rely PB::Capped on PA::Fenced by slot 0",
            "  slot 3 fairness PA::Fenced by supplies weak each Counter::inc",
        ],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
}

/// A needed fairness constraint nothing supplies leaves its slot unproved,
/// named by the guarantee and the constraint it needs.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn an_unsupplied_fairness_slot_names_the_constraint_it_needs() {
    let analysis = analyze("SysUnfair");
    let lines = analysis.item_lines(0);
    assert_eq!(lines.len(), 5, "{}", analysis.text);
    assert_eq!(
        lines[4..],
        ["  premise slot 2 fairness PA::Fenced on weak each Counter::inc: absent"],
        "{}",
        analysis.text
    );
    assert_eq!(analysis.exit, Some(22), "{}", analysis.text);
    assert_native(&analysis, "inconclusive");
    assert_eq!(
        analysis.item(0)["record"]["cause"],
        json!({"kind": "premise-unproved", "premise": 2, "result": "absent"}),
        "{}",
        analysis.item(0)
    );
    assert_declared_names(&lines);
}

/// A `depends` on a guarantee no component declares names the
/// `liveness-dependency` slot by the two guarantees it relates.
#[trace("FR-022-AC-17", "FR-022-AC-18")]
#[test]
fn a_liveness_dependency_mismatch_prints_its_relation() {
    let analysis = analyze("SysDepAbsent");
    assert_eq!(analysis.exit, Some(10), "{}", analysis.text);
    assert_native(&analysis, "refuted");
    let mismatch = &analysis.item(0)["counterexample"]["counterexample"];
    assert_eq!(mismatch["type"], "interface-mismatch", "{mismatch}");
    assert_eq!(mismatch["premise"], 1, "{mismatch}");
    let lines = analysis.item_lines(0);
    assert_eq!(
        lines[1..],
        ["  interface mismatch slot 1 liveness-dependency PB::Done on PA::Pings: component PA interface PA::Pings absent"],
        "{}",
        analysis.text
    );
    assert_declared_names(&lines);
}
