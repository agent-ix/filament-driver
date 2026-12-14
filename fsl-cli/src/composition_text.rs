// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text lines for a composition item FSL's native `fsl-composition` backend
//! settled (FSL FR-1044): its premise discharge record, the environment
//! records its verdict is conditional on, the premise that left it unproved,
//! the component counterexample and its replay, and a declared interface
//! mismatch. Each slot is named by the declared names the document carries,
//! so no line holds node-id JSON.

use ix_trace_rs::implements;
use serde_json::Value;

use crate::native_text;

/// The indented lines written after a composition item's line, empty for
/// any other item. `items` is the document's item list, which holds the
/// premise items a slot names.
#[implements("FR-022-AC-17")]
pub(crate) fn composition_lines(item: &Value, items: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    if item["request"]["kind"] != "composition" {
        return lines;
    }
    if let Some(mismatch) = interface_mismatch(item) {
        lines.push(mismatch_line(item, mismatch));
        return lines;
    }
    if let Some(discharge) = item.get("discharge").filter(|value| value.is_object()) {
        lines.push(discharge_line(discharge));
        for entry in discharge["discharges"].as_array().into_iter().flatten() {
            lines.push(discharge_entry_line(item, items, entry));
        }
    }
    for record in item["conditional_on"].as_array().into_iter().flatten() {
        lines.push(format!("  conditional on {}", environment_text(record)));
    }
    let cause = &item["record"]["cause"];
    if cause["kind"] == "premise-unproved" {
        if let Some(slot) = cause["premise"].as_u64() {
            lines.push(format!(
                "  premise slot {slot} {}: {}",
                slot_name(item, items, slot),
                cause["result"].as_str().unwrap_or("-")
            ));
        }
    }
    if let Some(replay) = item.get("replay").filter(|value| value.is_object()) {
        if let Some(line) = lasso_line(&item["counterexample"]) {
            lines.push(line);
        }
        lines.push(format!(
            "  replay {} reproduced={}",
            replay["target"]["state_clause"].as_str().unwrap_or("-"),
            replay["reproduced"]
        ));
    }
    lines
}

/// The FSpec FR-331 `interface-mismatch` counterexample the item carries.
fn interface_mismatch(item: &Value) -> Option<&Value> {
    let counterexample = &item["counterexample"]["counterexample"];
    (counterexample["type"] == "interface-mismatch").then_some(counterexample)
}

/// `interface mismatch slot <s> <role> <dependent> on <peer>: component <C>
/// interface <peer> <reason>`: the slot that needs the peer guarantee, and
/// the interface it needs by the name the slot declares for it (FSpec
/// FR-492: the mismatch's interface is the clause the slot names).
fn mismatch_line(item: &Value, mismatch: &Value) -> String {
    let slot = mismatch["premise"].as_u64();
    let needed_by = slot.map_or_else(|| "-".to_owned(), |slot| relation_text(item, slot));
    let interface = slot
        .and_then(|slot| premise_at(item, slot))
        .map_or_else(|| "-".to_owned(), |premise| member(premise, 1));
    format!(
        "  interface mismatch slot {} {needed_by}: component {} interface {interface} {}",
        slot.map_or_else(|| "-".to_owned(), |slot| slot.to_string()),
        mismatch["component"].as_str().unwrap_or("-"),
        mismatch["reason"].as_str().unwrap_or("-")
    )
}

/// `discharge rule=<rule> run=<digest> order=<slots>`, then the conclusion
/// fairness and each environment record used.
fn discharge_line(discharge: &Value) -> String {
    let mut line = format!(
        "  discharge rule={} run={} order={}",
        discharge["rule"].as_str().unwrap_or("-"),
        discharge["run"]["digest"].as_str().unwrap_or("-"),
        slots_text(&discharge["order"])
    );
    for constraint in discharge["fairness"].as_array().into_iter().flatten() {
        line.push_str(&format!(" fairness={}", fairness_text(constraint)));
    }
    for record in discharge["environment"].as_array().into_iter().flatten() {
        line.push_str(&format!(" environment={}", environment_text(record)));
    }
    line
}

/// One `discharges` entry, by its role: a component guarantee by its premise
/// item, a `rely` or `liveness-dependency` slot by the peer slot that
/// discharged it, a `fairness` slot by the constraint the composition
/// supplies, and an `environment` slot by the environment member.
fn discharge_entry_line(item: &Value, items: &[Value], entry: &Value) -> String {
    let slot = entry["slot"].as_u64();
    let slot_text = slot.map_or_else(|| "-".to_owned(), |slot| slot.to_string());
    let premise = slot.and_then(|slot| premise_at(item, slot));
    let by = &entry["by"];
    match entry["role"].as_str() {
        Some("component-guarantee") => {}
        Some(role @ ("rely" | "liveness-dependency")) => {
            let relation = premise.map_or_else(|| role.to_owned(), relation_of);
            return format!(
                "  slot {slot_text} {relation} by slot {}",
                scalar(&by["slot"])
            );
        }
        Some("fairness") => {
            let guarantee = premise.map_or_else(|| "-".to_owned(), |premise| member(premise, 0));
            let supplied = by
                .get("supplies")
                .filter(|value| value.is_object())
                .map_or_else(|| "-".to_owned(), fairness_text);
            return format!("  slot {slot_text} fairness {guarantee} by supplies {supplied}");
        }
        Some("environment") => {
            return format!(
                "  slot {slot_text} environment by {}",
                by["environment"].as_str().unwrap_or("-")
            );
        }
        role => return format!("  slot {slot_text} {} by -", role.unwrap_or("-")),
    }
    let premise = &entry["premise"]["request_index"];
    let name = premise
        .as_u64()
        .and_then(|index| item_at(items, index))
        .map_or_else(|| "-".to_owned(), premise_item_name);
    let documents = entry["documents"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|document| {
            format!(
                "{}@{}",
                document["reference"]["identity"].as_str().unwrap_or("-"),
                document["digest"].as_str().unwrap_or("-")
            )
        })
        .collect::<Vec<_>>();
    format!(
        "  slot {slot_text} {name}: premise item {} assumptions={} used={} certificate={} documents={}",
        scalar(premise),
        slots_text(&entry["assumptions"]),
        slots_text(&entry["assumptions_used"]),
        entry["certificate"].as_str().unwrap_or("-"),
        joined_or_dash(&documents)
    )
}

/// A slot's name: a `rely` or `liveness-dependency` slot as its relation, a
/// component guarantee as the premise item that settled it.
fn slot_name(item: &Value, items: &[Value], slot: u64) -> String {
    let Some(premise) = premise_at(item, slot) else {
        return "-".to_owned();
    };
    if premise["role"] != "component-guarantee" {
        return relation_text(item, slot);
    }
    let key = &premise["key"];
    items
        .iter()
        .find(|candidate| {
            candidate["request"]["claim"] == key["claim"]
                && candidate["package"] == key["component_package"]
        })
        .map_or_else(|| "-".to_owned(), premise_item_name)
}

/// A derived slot by its key's members, as the declaration spells them.
fn relation_text(item: &Value, slot: u64) -> String {
    premise_at(item, slot).map_or_else(|| "-".to_owned(), relation_of)
}

/// `<role> <dependent> on <peer>` for a `rely` or `liveness-dependency`
/// slot, `fairness <guarantee> on <kind> <granularity> <Type>::<operation>`
/// for a `fairness` slot, whose second member is the needed constraint as
/// JSON text, and `environment <member>` for an `environment` slot.
fn relation_of(premise: &Value) -> String {
    match premise["role"].as_str() {
        Some(role @ ("rely" | "liveness-dependency")) => {
            format!("{role} {} on {}", member(premise, 0), member(premise, 1))
        }
        Some("fairness") => {
            let needed = premise["key"]["members"][1]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .filter(Value::is_object)
                .map_or_else(|| "-".to_owned(), |constraint| fairness_text(&constraint));
            format!("fairness {} on {needed}", member(premise, 0))
        }
        Some("environment") => format!("environment {}", member(premise, 0)),
        role => role.unwrap_or("-").to_owned(),
    }
}

/// The derived slot key's member at `index` as a declared name, `-` when it
/// is missing.
fn member(premise: &Value, index: usize) -> String {
    premise["key"]["members"][index]
        .as_str()
        .unwrap_or("-")
        .to_owned()
}

/// The composition request's `premises` entry for `slot`.
fn premise_at(item: &Value, slot: u64) -> Option<&Value> {
    let slot = usize::try_from(slot).ok()?;
    item["request"]["premises"].as_array()?.get(slot)
}

/// The document item whose `request_index` is `index`.
fn item_at(items: &[Value], index: u64) -> Option<&Value> {
    items
        .iter()
        .find(|candidate| candidate["request_index"].as_u64() == Some(index))
}

/// A premise item as `<claim> (<component package>)`.
fn premise_item_name(item: &Value) -> String {
    let claim = item["claim_name"].as_str().unwrap_or("-");
    match item["package"].as_str() {
        Some(package) => format!("{claim} ({package})"),
        None => claim.to_owned(),
    }
}

/// A temporal counterexample as `counterexample prefix=<steps> loop=<steps>`,
/// each step the call it takes; `None` for any other counterexample.
fn lasso_line(counterexample: &Value) -> Option<String> {
    let prefix = counterexample.get("prefix")?.as_array()?;
    let lasso = counterexample["loop"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    Some(format!(
        "  counterexample prefix={} loop={}",
        steps_text(prefix),
        steps_text(lasso)
    ))
}

fn steps_text(steps: &[Value]) -> String {
    let calls = steps
        .iter()
        .map(|step| {
            let transition = &step["transition"];
            if transition.get("operation").is_some() {
                native_text::call_text(transition)
            } else {
                transition["type"].as_str().unwrap_or("-").to_owned()
            }
        })
        .collect::<Vec<_>>();
    if calls.is_empty() {
        "-".to_owned()
    } else {
        calls.join(", ")
    }
}

/// A conclusion-fairness constraint as `<kind> <granularity> <Type>::<operation>`.
fn fairness_text(constraint: &Value) -> String {
    let operation = &constraint["operation"];
    let name = operation["name"].as_str().unwrap_or("-");
    let owner = operation["declaring_type"]["original"]["node"]
        .as_str()
        .and_then(declared_type);
    let operation = owner.map_or_else(|| name.to_owned(), |owner| format!("{owner}::{name}"));
    format!(
        "{} {} {operation}",
        constraint["kind"].as_str().unwrap_or("-"),
        constraint["granularity"].as_str().unwrap_or("-")
    )
}

/// The declared type a declaring-type node names: the last segment of the
/// last `ix://` name its spelling quotes.
fn declared_type(node: &str) -> Option<&str> {
    node.split('"')
        .rfind(|segment| segment.starts_with("ix://"))
        .and_then(|qualified| qualified.rsplit('/').next())
}

/// An environment record as `<name>@<digest>`.
fn environment_text(record: &Value) -> String {
    format!(
        "{}@{}",
        record["name"].as_str().unwrap_or("-"),
        record["digest"].as_str().unwrap_or("-")
    )
}

/// A list of slot indices joined by `,`, or `-` when empty or absent.
fn slots_text(slots: &Value) -> String {
    let slots = slots
        .as_array()
        .into_iter()
        .flatten()
        .map(scalar)
        .collect::<Vec<_>>();
    joined_or_dash(&slots)
}

fn joined_or_dash(parts: &[String]) -> String {
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(",")
    }
}

/// A string or number member as written, `-` for anything else.
fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => "-".to_owned(),
    }
}
