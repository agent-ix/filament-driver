// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text forms of the native documents FSL writes in place of an outcome
//! document (`items`, `synthesis` and `verification_plan` runs) and of the
//! values and causes they carry. A value is written in source form and a
//! declared type by its declared name, so no line holds a JSON document.

use filament_semantic_value::catalog::Category;
use ix_trace_rs::implements;
use serde_json::Value;

/// The text form of a native `run` result, or `None` for a shape this
/// renderer does not know (the caller keeps the document's JSON then).
#[implements("FR-002-AC-35")]
pub(crate) fn run_text(document: &Value, category: Category) -> Option<String> {
    let mut lines = vec![format!(
        "run: {} (exit {})",
        category.as_str(),
        category.exit_code()
    )];
    if document["format"] == "native-run-items/1" {
        items_lines(document, &mut lines);
    } else if let Some(plan) = document.get("synthesis") {
        synthesis_lines(plan, &mut lines);
    } else if let Some(plan) = document.get("verification_plan") {
        verification_plan_lines(plan, &mut lines);
    } else {
        return None;
    }
    let mut text = lines.join("\n");
    text.push('\n');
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

/// A cause object as its `kind` and its scalar members, `transition` as the
/// call it names; state keys and other nested members are left out.
#[implements("FR-022-AC-16")]
pub(crate) fn cause_text(cause: &Value) -> String {
    let Some(fields) = cause.as_object() else {
        return scalar_text(cause);
    };
    let Some(kind) = fields.get("kind").and_then(Value::as_str) else {
        return compact_json(cause);
    };
    let mut text = kind.to_owned();
    for (name, value) in fields {
        if name == "kind" {
            continue;
        }
        if name == "transition" && value.is_object() {
            text.push_str(&format!(" transition={}", call_text(value)));
        } else if !value.is_object() && !value.is_array() && !value.is_null() {
            text.push_str(&format!(" {name}={}", scalar_text(value)));
        }
    }
    text
}

/// An operation applied to its receiver, `<receiver>.<operation>(<arguments>)`.
fn call_text(call: &Value) -> String {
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

    use super::{decimal_text, identity_text, value_text};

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
}
