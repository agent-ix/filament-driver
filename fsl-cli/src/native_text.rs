// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text forms of the native documents FSL writes in place of an outcome
//! document (`items`, `synthesis`, `verification_plan`, `model_based_test`
//! and `tl_lowering` runs) and of the values and causes they carry. A value is
//! written in source form and a declared type by its declared name, so no
//! line holds a JSON document.

use filament_semantic_value::catalog::Category;
use ix_trace_rs::implements;
use serde_json::Value;

/// The text form of a native `run` result, or `None` for a shape this
/// renderer does not know (the caller keeps the document's JSON then).
#[implements("FR-002-AC-35", "FR-026-AC-2")]
pub(crate) fn run_text(document: &Value, category: Category) -> Option<String> {
    if document["format"] == "native-replay/1" {
        return replay_text(document, category);
    }
    let mut lines = vec![format!(
        "run: {} (exit {})",
        category.as_str(),
        category.exit_code()
    )];
    if document["format"] == "native-run-items/1" {
        items_lines(document, &mut lines);
    } else if let Some(plan) = document.get("synthesis") {
        synthesis_lines(plan, &mut lines);
    } else if let Some(test) = document.get("model_based_test") {
        model_based_test_lines(test, &mut lines);
    } else if let Some(lowering) = document.get("tl_lowering") {
        tl_lowering_lines(lowering, &mut lines);
    } else {
        verification_plan_lines(document.get("verification_plan")?, &mut lines);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    Some(text)
}

/// A native replay result FSL gave no outcome document for: the header and
/// one line per result row, or `None` when the document holds no rows.
#[implements("FR-026-AC-2")]
fn replay_text(document: &Value, category: Category) -> Option<String> {
    let mut text = format!(
        "replay: {} (exit {})\n",
        category.as_str(),
        category.exit_code()
    );
    for (index, row) in document["result"]["results"].as_array()?.iter().enumerate() {
        let arm = row["arm"].as_str()?;
        let settlement = row["settlement"].as_str()?;
        text.push_str(&format!("result {index}: {arm} {settlement}\n"));
    }
    Some(text)
}

fn items_lines(document: &Value, lines: &mut Vec<String>) {
    for item in document["items"].as_array().into_iter().flatten() {
        let selection = scalar_text(&item["selection"]);
        let object = item["object"]["key"]
            .as_str()
            .map_or_else(String::new, |key| format!(" object {key}"));
        lines.push(format!(
            "item {selection}{object}: {}",
            item_result_text(&item["result"])
        ));
    }
}

/// One item's result: a call's outcome, a clause run's result and category,
/// or a refusal's code and FSL's message.
fn item_result_text(result: &Value) -> String {
    if result["format"] == "spine-run-result/1" {
        return call_outcome_text(result);
    }
    if let Some(code) = result["code"].as_str() {
        let label = match result["cause"].as_str() {
            Some(cause) => format!("{code}/{cause}"),
            None => code.to_owned(),
        };
        let message = result["message"].as_str().unwrap_or_default();
        return format!("refused {label}: {message}");
    }
    let mut text = format!(
        "{} ({})",
        result["result"].as_str().unwrap_or("-"),
        result["category"].as_str().unwrap_or("-")
    );
    if let Some(clause) = result["clause"].as_str() {
        text.push_str(&format!(" clause {clause}"));
    }
    text
}

fn call_outcome_text(result: &Value) -> String {
    let function = result["function"].as_str().unwrap_or("-");
    let outcome = &result["outcome"];
    let kind = outcome["kind"].as_str().unwrap_or("-");
    match kind {
        "completed" => format!("completed {function} = {}", value_text(&outcome["value"])),
        "undefined" => match outcome["reason"].as_str() {
            Some(reason) => format!("undefined {function} ({reason})"),
            None => format!("undefined {function}"),
        },
        "incomplete" => match outcome["setting"].as_str().or(outcome["limit"].as_str()) {
            Some(setting) => format!("incomplete {function} limit {setting}"),
            None => format!("incomplete {function}"),
        },
        other => format!("{other} {function}"),
    }
}

fn synthesis_lines(plan: &Value, lines: &mut Vec<String>) {
    let mut head = format!(
        "synthesis {}: {}",
        plan["declaration"].as_str().unwrap_or("-"),
        plan["status"].as_str().unwrap_or("-")
    );
    if let Some(certification) = plan["certification"].as_str() {
        head.push_str(&format!(" ({certification})"));
    }
    lines.push(head);
    if !plan["cause"].is_null() {
        lines.push(format!("  cause: {}", cause_text(&plan["cause"])));
    }
    let objective = &plan["objective"];
    if objective.is_object() {
        lines.push(format!(
            "  objective: {} {} = {}",
            objective["direction"].as_str().unwrap_or("-"),
            objective["expression"].as_str().unwrap_or("-"),
            value_text(&objective["value"])
        ));
    }
    if let Some(states) = plan["explored"]["states"].as_u64() {
        lines.push(format!("  explored: {states} states"));
    }
    for step in plan["plan"]["steps"].as_array().into_iter().flatten() {
        lines.push(format!(
            "  step {}: {}",
            scalar_text(&step["index"]),
            call_text(step)
        ));
    }
    let replay = &plan["replay"];
    if let Some(outcome) = replay["outcome"].as_str() {
        lines.push(format!(
            "  replay: {outcome} ({} steps)",
            scalar_text(&replay["steps"])
        ));
    }
}

fn verification_plan_lines(plan: &Value, lines: &mut Vec<String>) {
    lines.push(format!(
        "plan {}: {}",
        plan["plan"].as_str().unwrap_or("-"),
        plan["status"].as_str().unwrap_or("not executed")
    ));
    if let Some(document) = plan["document"].as_object() {
        let count = |member: &str| {
            document
                .get(member)
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        };
        lines.push(format!(
            "  plan document: {} steps, {} edges",
            count("nodes"),
            count("edges")
        ));
    }
    for (name, disposition) in plan["dispositions"].as_object().into_iter().flatten() {
        let mut line = format!(
            "  step {name}: {} ({})",
            disposition["status"].as_str().unwrap_or("not run"),
            disposition["method"].as_str().unwrap_or("-")
        );
        let cause = &disposition["result"]["cause"];
        if !cause.is_null() {
            line.push(' ');
            line.push_str(&cause_text(cause));
        }
        if let Some(blocker) = disposition["blocked_by"].as_str() {
            line.push_str(&format!(" blocked by {blocker}"));
        }
        lines.push(line);
    }
}

/// A model-based test record: the clause and result, the settlement cause or
/// diagnostic, the case and check counts, the partition coverage and a
/// refuted record's retained counterexample.
fn model_based_test_lines(test: &Value, lines: &mut Vec<String>) {
    lines.push(format!(
        "model-based test {}: {}",
        node_name(&test["clause"]),
        test["result"].as_str().unwrap_or("-")
    ));
    if test["cause"].is_object() {
        lines.push(format!("  cause: {}", tagged_text(&test["cause"], "type")));
    }
    let diagnostic = &test["diagnostic"];
    if let Some(code) = diagnostic["code"].as_str() {
        lines.push(format!(
            "  diagnostic: {code}/{}: {}",
            diagnostic["cause"].as_str().unwrap_or("-"),
            diagnostic["detail"]["reason"].as_str().unwrap_or("-")
        ));
    }
    let cases = &test["cases"];
    lines.push(format!(
        "  cases: {} generated, {} passed, {} failed, {} discarded",
        scalar_text(&cases["generated"]),
        scalar_text(&cases["passed"]),
        scalar_text(&cases["failed"]),
        scalar_text(&cases["discarded"])
    ));
    for (reason, discard) in cases["discarded_by"].as_object().into_iter().flatten() {
        if discard["count"].as_u64().is_some_and(|count| count > 0) {
            lines.push(format!(
                "  discarded {reason}: {} (first case {})",
                scalar_text(&discard["count"]),
                scalar_text(&discard["first_case"])
            ));
        }
    }
    lines.push(format!(
        "  checks: {} evaluated",
        scalar_text(&test["checks"]["evaluated"])
    ));
    let coverage = &test["partition_coverage"];
    let mut partitions = format!(
        "  partitions: {}",
        coverage["status"].as_str().unwrap_or("-")
    );
    for (reason, count) in coverage["uncovered"].as_object().into_iter().flatten() {
        partitions.push_str(&format!(", {} uncovered {reason}", scalar_text(count)));
    }
    lines.push(partitions);
    let counterexample = &test["counterexample"];
    if counterexample.is_object() {
        lines.push(format!(
            "  counterexample: {}",
            counterexample_text(counterexample)
        ));
    }
    let retained = &test["retained"];
    if let Some(disposition) = retained["disposition"].as_str() {
        lines.push(format!(
            "  retained: {disposition}, {}, replay {}",
            retained["minimality"].as_str().unwrap_or("-"),
            retained["replay"].as_str().unwrap_or("-")
        ));
    }
}

/// A value clause's assignments as `<parameter> = <value>`; a trace by its
/// step count; any other counterexample by its kind.
fn counterexample_text(counterexample: &Value) -> String {
    if counterexample["type"] == "assignments" {
        return counterexample["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|assigned| {
                format!(
                    "{} = {}",
                    parameter_name(&assigned["parameter"]),
                    value_text(&assigned["value"])
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    if let Some(steps) = counterexample["steps"].as_array() {
        return format!("trace of {} steps", steps.len());
    }
    counterexample["type"]
        .as_str()
        .or(counterexample["format"].as_str())
        .unwrap_or("contract")
        .to_owned()
}

/// A declaration's name: the last text segment of its node path.
fn node_name(node: &Value) -> String {
    node["path"]
        .as_array()
        .and_then(|path| path.iter().rev().find_map(Value::as_str))
        .unwrap_or("-")
        .to_owned()
}

/// A parameter's declared name: the first text segment after `name` in its
/// node path (the segments between are the name's type node).
fn parameter_name(node: &Value) -> String {
    let path = node["path"].as_array().map_or(&[][..], Vec::as_slice);
    path.iter()
        .skip_while(|segment| segment.as_str() != Some("name"))
        .skip(1)
        .find_map(Value::as_str)
        .unwrap_or("-")
        .to_owned()
}

/// A temporal-logic lowering record: the clause, disposition and
/// correspondence, then a supported lowering's formula, atoms,
/// classification and cross-evaluation, or an unsupported one's dimensions.
fn tl_lowering_lines(lowering: &Value, lines: &mut Vec<String>) {
    let mut head = format!(
        "lowering {}: {}",
        lowering["clause"].as_str().unwrap_or("-"),
        lowering["disposition"].as_str().unwrap_or("-")
    );
    if let Some(correspondence) = lowering["correspondence"].as_str() {
        head.push_str(&format!(" under {correspondence}"));
    }
    if let Some(classified) = lowering["classified"].as_str() {
        head.push_str(&format!(" (classified {classified})"));
    }
    lines.push(head);
    if let Some(formula) = lowering["formula"].as_str() {
        lines.push(format!("  formula: {formula}"));
    }
    for (name, atom) in lowering["atoms"].as_object().into_iter().flatten() {
        lines.push(format!("  atom {name}: {}", scalar_text(atom)));
    }
    let classification = |value: &Value| {
        format!(
            "{} {}",
            value["correspondence"].as_str().unwrap_or("-"),
            value["fragment"].as_str().unwrap_or("-")
        )
    };
    if lowering["classification"].is_object() {
        lines.push(format!(
            "  classification: {}",
            classification(&lowering["classification"])
        ));
    }
    let fault = &lowering["classification_fault"];
    if fault.is_object() {
        lines.push(format!(
            "  classification-loss: native {}, lowered {}",
            classification(&fault["native"]),
            classification(&fault["lowered"])
        ));
    }
    let cross = &lowering["cross_evaluation"];
    if cross.is_object() {
        lines.push(format!(
            "  cross-evaluation: {} traces, {} positions, {}",
            scalar_text(&cross["traces"]),
            scalar_text(&cross["positions"]),
            if cross["agree"] == true {
                "agree"
            } else {
                "disagree"
            }
        ));
        for fault in cross["faults"].as_array().into_iter().flatten() {
            lines.push(format!(
                "  correspondence-loss trace {} position {}: native {}, tl {}",
                scalar_text(&fault["trace"]),
                scalar_text(&fault["position"]),
                scalar_text(&fault["native"]),
                scalar_text(&fault["tl"])
            ));
        }
    }
    if let Some(dimensions) = lowering["dimensions"].as_array() {
        let names = dimensions.iter().map(scalar_text).collect::<Vec<_>>();
        lines.push(format!("  dimensions: {}", names.join(", ")));
    }
}

/// A cause object as its `kind` followed by ` <member>=<value>` for each
/// member in name order. A list of scalars is written `a,b`, a nested object
/// member by member as `<member>.<inner>=<value>` and a list of objects by
/// index as `<member>.<index>.<inner>=<value>`. A transition is the call it
/// names; state payloads (`post_states` and every `{key}` state locus) are
/// left out.
#[implements("FR-022-AC-16")]
pub(crate) fn cause_text(cause: &Value) -> String {
    tagged_text(cause, "kind")
}

/// A cause object as its `tag` member followed by its other members, as
/// [`cause_text`] writes them.
fn tagged_text(cause: &Value, tag: &str) -> String {
    let Some(fields) = cause.as_object() else {
        return scalar_text(cause);
    };
    let mut text = fields.get(tag).map(scalar_text).unwrap_or_default();
    for (name, value) in fields {
        if name != tag && name != "post_states" {
            push_member(&mut text, name, value);
        }
    }
    text.trim_start().to_owned()
}

/// Append ` <path>=<value>` for `value`, recursing into nested objects and
/// lists of non-scalars.
fn push_member(text: &mut String, path: &str, value: &Value) {
    match value {
        Value::Null => {}
        Value::Object(members) if is_state_locus(members) => {}
        Value::Object(members) if members.contains_key("operation") => {
            text.push_str(&format!(" {path}={}", call_text(value)));
        }
        Value::Object(members) => {
            for (name, inner) in members {
                push_member(text, &format!("{path}.{name}"), inner);
            }
        }
        Value::Array(items) if items.iter().all(is_scalar) => {
            let joined = items.iter().map(scalar_text).collect::<Vec<_>>().join(",");
            text.push_str(&format!(" {path}={joined}"));
        }
        Value::Array(items) => {
            for (index, inner) in items.iter().enumerate() {
                push_member(text, &format!("{path}.{index}"), inner);
            }
        }
        _ => text.push_str(&format!(" {path}={}", scalar_text(value))),
    }
}

/// A state locus, `{"key": <base64 state key>}`: a state payload, not text.
fn is_state_locus(members: &serde_json::Map<String, Value>) -> bool {
    members.len() == 1 && members.contains_key("key")
}

fn is_scalar(value: &Value) -> bool {
    !value.is_object() && !value.is_array() && !value.is_null()
}

/// An operation applied to its receiver, `<receiver>.<operation>(<arguments>)`.
pub(crate) fn call_text(call: &Value) -> String {
    let operation = call["operation"].as_str().map_or("-", declared_name);
    let arguments = call["arguments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|argument| {
            format!(
                "{}={}",
                argument["parameter"].as_str().unwrap_or("-"),
                value_text(&argument["value"])
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    match call["receiver"]["identity"].as_str() {
        Some(identity) => format!("{}.{operation}({arguments})", identity_text(identity)),
        None => format!("{operation}({arguments})"),
    }
}

/// A native run value (FSL FR-650's value grammar) in source form.
pub(crate) fn value_text(value: &Value) -> String {
    let join = |items: &Value| {
        items
            .as_array()
            .into_iter()
            .flatten()
            .map(value_text)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let text = |member: &str| value[member].as_str().unwrap_or_default().to_owned();
    match value["type"].as_str() {
        Some("integer") => text("value"),
        Some("boolean") => scalar_text(&value["value"]),
        Some("string" | "text") => Value::String(text("value")).to_string(),
        Some("json_object") => text("value"),
        Some("bytes") => format!("0x{}", text("value")),
        Some("rational") => with_unit(
            value,
            format!("{}/{}", text("numerator"), text("denominator")),
        ),
        Some("decimal") => with_unit(value, decimal_text(&text("coefficient"), &text("scale"))),
        Some("float64") => u64::from_str_radix(&text("bits"), 16)
            .map_or_else(|_| text("bits"), |bits| f64::from_bits(bits).to_string()),
        Some("enum") => format!("{}::{}", type_name(&value["name"]), text("member")),
        Some("record") => {
            let fields = value["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|field| {
                    format!(
                        "{}: {}",
                        field["name"].as_str().unwrap_or("-"),
                        value_text(&field["value"])
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{} {{ {fields} }}", type_name(&value["name"]))
        }
        Some("tuple") => format!(
            "{}({})",
            type_name(&value["name"]),
            join(&value["components"])
        ),
        Some("sequence") => format!("[{}]", join(&value["elements"])),
        Some("set") => format!("{{{}}}", join(&value["elements"])),
        Some("map") => {
            let entries = value["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| {
                    format!(
                        "{}: {}",
                        value_text(&entry["key"]),
                        value_text(&entry["value"])
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{entries}}}")
        }
        Some("option") if value["value"].is_null() => "none".to_owned(),
        Some("option") => format!("some({})", value_text(&value["value"])),
        Some("reference") => match value["identity"].as_str() {
            Some(identity) => format!(
                "{} {}",
                declared_name(
                    value["object_type"]["original"]["node"]
                        .as_str()
                        .unwrap_or("-")
                ),
                identity_text(identity)
            ),
            None => compact_json(value),
        },
        _ => compact_json(value),
    }
}

fn with_unit(value: &Value, magnitude: String) -> String {
    match value["unit"].as_str() {
        Some(unit) => format!("{magnitude} {unit}"),
        None => magnitude,
    }
}

/// `coefficient` scaled down by `scale` decimal digits: `60`, `2` is `0.60`.
fn decimal_text(coefficient: &str, scale: &str) -> String {
    let Ok(scale) = scale.parse::<usize>() else {
        return coefficient.to_owned();
    };
    let (sign, digits) = match coefficient.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", coefficient),
    };
    if scale == 0 {
        return coefficient.to_owned();
    }
    let digits = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    format!("{sign}{whole}.{fraction}")
}

/// The declared name a value's `name` member identifies. The member is
/// node-id JSON text (`{"node": N, "package": P}`); `N`'s last path segment
/// is the name the source declared.
fn type_name(name: &Value) -> String {
    let Some(text) = name.as_str() else {
        return "-".to_owned();
    };
    match serde_json::from_str::<Value>(text) {
        Ok(node) => node["node"]
            .as_str()
            .map_or_else(|| text.to_owned(), |node| declared_name(node).to_owned()),
        Err(_) => text.to_owned(),
    }
}

/// The last segment of a qualified name: `ix://example/rover/Rover/brake`
/// is `brake`.
fn declared_name(qualified: &str) -> &str {
    qualified.rsplit('/').next().unwrap_or(qualified)
}

/// An object identity, written as lowercase hex bytes, as its text when the
/// bytes are printable UTF-8.
fn identity_text(hex: &str) -> String {
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| {
            hex.get(at..at + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
        })
        .collect::<Option<Vec<u8>>>();
    match bytes.and_then(|bytes| String::from_utf8(bytes).ok()) {
        Some(text) if !text.is_empty() && !text.chars().any(char::is_control) => text,
        _ => format!("0x{hex}"),
    }
}

fn scalar_text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn compact_json(value: &Value) -> String {
    ix_cli_kit::json::encode_canonical(value, false).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use ix_trace_rs::trace;

    use super::{cause_text, decimal_text, identity_text, value_text};

    /// Scalar and composite values read as source text. No acceptance
    /// criterion is asserted here.
    #[test]
    fn values_render_in_source_form() {
        let name = r#"{"node":"Point","package":"example:rec"}"#;
        let record = json!({"type": "record", "name": name, "fields": [
            {"name": "x", "value": {"type": "integer", "value": "0"}},
            {"name": "y", "value": {"type": "boolean", "value": true}}]});
        assert_eq!(value_text(&record), "Point { x: 0, y: true }");
        let cell = r#"{"node":"ix://example/robot-routes/Cell","package":"example/robot-routes"}"#;
        assert_eq!(
            value_text(&json!({"type": "enum", "name": cell, "member": "West"})),
            "Cell::West"
        );
        assert_eq!(
            value_text(&json!({"type": "option", "value": {"type": "text", "value": "a"}})),
            "some(\"a\")"
        );
        assert_eq!(decimal_text("60", "2"), "0.60");
        assert_eq!(decimal_text("-5", "3"), "-0.005");
        assert_eq!(identity_text("616461"), "ada");
        assert_eq!(identity_text("00ff"), "0x00ff");
    }

    /// A list of scalars joins its values; a nested object writes each
    /// member under its path; a state locus and `post_states` are left out
    /// and a transition is the call it names.
    #[trace("FR-022-AC-16")]
    #[test]
    fn cause_members_render_lists_and_nested_objects() {
        let cross_model = json!({"kind": "unsupported-requested-capability",
            "code": "unsupported_projection", "refusal": "cross-model-state",
            "models": ["test/bank", "test/ledger"]});
        assert_eq!(
            cause_text(&cross_model),
            "unsupported-requested-capability code=unsupported_projection \
             models=test/bank,test/ledger refusal=cross-model-state"
        );
        let stale = json!({"kind": "stale-dependency",
            "requested": {"kind": "refinement", "name": "OtherRefinement"},
            "recompiled": {"kind": "refinement", "name": "CasRefinesCounter"}});
        assert_eq!(
            cause_text(&stale),
            "stale-dependency recompiled.kind=refinement recompiled.name=CasRefinesCounter \
             requested.kind=refinement requested.name=OtherRefinement"
        );
        let weak = json!({"kind": "weak-access-shape", "failures": [
            {"site": "s0", "shape": {"reads": ["a", "b"]}}]});
        assert_eq!(
            cause_text(&weak),
            "weak-access-shape failures.0.shape.reads=a,b failures.0.site=s0"
        );
        let not_markov = json!({"kind": "not-markov", "post_state_count": 2,
            "post_states": [{"key": "eyJh"}, {"key": "eyJi"}], "state": {"key": "eyJj"},
            "transition": {"type": "transition", "operation": "ix://test/counter/Counter/inc",
                "arguments": [], "receiver": {"identity": "61"}}});
        assert_eq!(
            cause_text(&not_markov),
            "not-markov post_state_count=2 transition=a.inc()"
        );
    }
}
