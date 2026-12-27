// SPDX-License-Identifier: AGPL-3.0-or-later
//! A `filament.plugin-wire/v1` process provider for the `fsl analyze
//! --provider-config` tests (FSL FR-635): it sends one `hello` whose FR-331
//! manifest advertises (`value-validity`, `<mode>`) over `integer`, then
//! answers every request item with `<result>` until `shutdown`. The result
//! `refuted` also reports the integer 0 for the parameter whose node identity
//! is in `FSL_TEST_PROVIDER_PARAMETER`: the node FSL sent as the request item's
//! first unbounded domain (`request.items[0].extent.domains[0].domain.node` in the
//! request log). Unset, the parameter is null, a malformed witness.
//!
//! Usage: `fsl-test-provider <backend> <mode> <result> [<request-log>|-]
//! [<shutdown-marker>|-] [<descendant-ready> <descendant-leaked>] [<startup-marker>]`.
//! When `<request-log>` is given, each request body is written to it; when
//! `<shutdown-marker>` is given, it is written once `shutdown` arrives. The
//! results `term` and `int` instead signal the parent `fsl` process while
//! the request is open (Linux and macOS), first starting a descendant that
//! writes `<descendant-ready>` and, if it survives three seconds,
//! `<descendant-leaked>`.
//! Transport-failure results are `timeout` (no response), `frame-overflow`
//! (a 1048577-byte frame), `noncanonical` (noncanonical JSON), `garbage`
//! (an invalid result body), `wrong-kind`, `unrouted` and `wrong-backend`
//! (a result whose capability, request index or backend differs from the request).
//! General responses share one complete outcome fixture. `undecided` is a valid
//! inconclusive response; `malformed-proof` removes its required proof basis;
//! `out-of-range` and `maximum-unrouted` add an extra result at the two adjacent
//! wire-count boundaries; `missing-result` answers only the first routed item.
//! `supported-without-result` retains the final supported disposition without
//! its terminal result.

use std::io::{self, Read, Write};

use serde_json::{json, Value};

const PROTOCOL: &str = "filament.plugin-wire/v1";
const CONTRACT: &str = "filament.backend-provider/v1";
const VOCABULARY: &str = "filament.capability-kind/v1";

fn read_frame(input: &mut impl Read) -> Option<Value> {
    let mut prefix = [0_u8; 8];
    input.read_exact(&mut prefix).ok()?;
    let length = usize::try_from(u64::from_be_bytes(prefix)).ok()?;
    let mut payload = vec![0_u8; length];
    input.read_exact(&mut payload).ok()?;
    serde_json::from_slice(&payload).ok()
}

fn write_frame(output: &mut impl Write, value: &Value) -> io::Result<()> {
    let payload = serde_json::to_vec(value)?;
    let length = u64::try_from(payload.len()).map_err(io::Error::other)?;
    output.write_all(&length.to_be_bytes())?;
    output.write_all(&payload)?;
    output.flush()
}

/// `descendant <ready> <leaked>`: write `<ready>`, then write `<leaked>`
/// three seconds later unless the process is killed first.
fn descendant(ready: &str, leaked: &str) -> io::Result<()> {
    std::fs::write(ready, b"ready")?;
    std::thread::sleep(std::time::Duration::from_secs(3));
    std::fs::write(leaked, b"leaked")
}

#[cfg(unix)]
fn z3_control(path: &std::path::Path, mode: &str) -> io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("-version")) {
        if mode == "z3-query-never-starts" {
            let probed = path.with_extension("probed");
            if probed.exists() {
                std::fs::remove_file(path)?;
            } else {
                std::fs::write(probed, b"probed")?;
            }
        }
        return writeln!(io::stdout(), "Z3 version 4.16.0");
    }
    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    if mode == "z3-query-stopped" {
        std::fs::write(path.with_extension("started"), b"started")?;
        std::thread::sleep(std::time::Duration::from_secs(45));
        return Err(io::Error::other("the test did not interrupt the query"));
    }
    writeln!(io::stdout(), "sat")
}

fn main() -> io::Result<()> {
    if let Ok(path) = std::env::current_exe() {
        let stem = path.file_stem().and_then(std::ffi::OsStr::to_str);
        if matches!(stem, Some("cvc5-sentinel" | "z3-sentinel")) {
            return std::fs::write(path.with_extension("started"), b"started");
        }
        #[cfg(unix)]
        if let Some(mode @ ("z3-query-disagrees" | "z3-query-stopped" | "z3-query-never-starts")) =
            stem
        {
            return z3_control(&path, mode);
        }
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let [kind, ready, leaked] = arguments.as_slice() {
        if kind == "descendant" {
            return descendant(ready, leaked);
        }
    }
    let [backend, mode, result, rest @ ..] = arguments.as_slice() else {
        return Err(io::Error::other(
            "usage: fsl-test-provider <backend> <mode> <result> [<request-log>|-] \
             [<shutdown-marker>|-] [<descendant-ready> <descendant-leaked>] [<startup-marker>]",
        ));
    };
    let log = rest.first().filter(|log| log.as_str() != "-");
    let shutdown_marker = rest.get(1).filter(|marker| marker.as_str() != "-");
    // With `term` or `int`, a descendant in the provider's process group
    // that the host must reap before `fsl` reports the settled outcome.
    let descendant_markers = rest.get(2).zip(rest.get(3));
    if let Some(started) = rest.get(4) {
        std::fs::write(started, b"started")?;
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let hybrid = mode.starts_with("hybrid");
    let mut descriptor = json!({
        "backend": backend,
        "advertises": [{"kind": "value-validity", "mode": mode}],
        "domains": ["integer"],
        "tool": {"name": "fsl-test-provider", "version": env!("CARGO_PKG_VERSION")},
    });
    if hybrid {
        descriptor["fairness_kinds"] = json!([]);
        descriptor["bounds"] = json!({"max_solver_steps": 1000, "max_solver_time": 1});
        descriptor["advertises"] = match mode.as_str() {
            "hybrid-bounded" => json!([{"kind": "temporal-satisfaction", "mode": "bounded"}]),
            "hybrid-unbounded" => json!([{"kind": "temporal-satisfaction", "mode": "unbounded"}]),
            _ => json!([
                {"kind": "temporal-satisfaction", "mode": "bounded"},
                {"kind": "temporal-satisfaction", "mode": "unbounded"},
            ]),
        };
        if mode != "hybrid-no-dynamics" {
            descriptor["dynamics"] = json!(["hybrid"]);
        }
        if mode == "hybrid-mixed" {
            if let Some(entries) = descriptor["advertises"].as_array_mut() {
                entries.push(json!({"kind": "value-validity", "mode": "unbounded"}));
            }
            descriptor["domains"] = json!(["integer"]);
        }
    }
    write_frame(
        &mut output,
        &json!({
            "protocol": PROTOCOL, "id": 0, "kind": "hello",
            "body": {
                "contract_version": CONTRACT,
                "capability_vocabulary": VOCABULARY,
                "manifest": [descriptor],
            },
        }),
    )?;
    while let Some(envelope) = read_frame(&mut input) {
        match envelope["kind"].as_str() {
            Some("shutdown") => {
                if let Some(marker) = shutdown_marker {
                    std::fs::write(marker, b"shutdown")?;
                }
                break;
            }
            Some("request") => {}
            _ => return Err(io::Error::other("unexpected frame")),
        }
        let body = &envelope["body"];
        if let Some(log) = log {
            std::fs::write(log, body.to_string())?;
        }
        if result == "memory-breach-partial" {
            output.write_all(&64_u64.to_be_bytes())?;
            output.write_all(b"{\"")?;
            output.flush()?;
        }
        // The transport failures the driver must settle: an answer that never
        // comes (the host ends the process at the deadline), a length prefix
        // one byte over a 1048576-byte frame limit, and a frame that is not
        // RFC 8785 canonical.
        match result.as_str() {
            "timeout" => {
                std::thread::sleep(std::time::Duration::from_secs(60));
                return Ok(());
            }
            "frame-overflow" => {
                output.write_all(&1_048_577_u64.to_be_bytes())?;
                output.flush()?;
                let _ = read_frame(&mut input);
                return Ok(());
            }
            "noncanonical" => {
                let payload = serde_json::to_vec_pretty(&json!({
                    "protocol": PROTOCOL, "id": envelope["id"], "kind": "result",
                    "body": {},
                }))?;
                let length = u64::try_from(payload.len()).map_err(io::Error::other)?;
                output.write_all(&length.to_be_bytes())?;
                output.write_all(&payload)?;
                output.flush()?;
                let _ = read_frame(&mut input);
                return Ok(());
            }
            _ => {}
        }
        match result.as_str() {
            "memory-breach" | "memory-breach-partial" => {
                fsl_test_provider::consume_resource(fsl_test_provider::ResourceWorkload::Memory)
            }
            "cpu-breach" => {
                fsl_test_provider::consume_resource(fsl_test_provider::ResourceWorkload::Cpu)
            }
            _ => {}
        }
        // `term` and `int` send that signal to `fsl` while the request is
        // open, then wait for the host's `cancel` and stop answering.
        if let Some(signal) = match result.as_str() {
            "term" => Some("-TERM"),
            "int" => Some("-INT"),
            _ => None,
        } {
            if let Some((ready, leaked)) = descendant_markers {
                std::process::Command::new(std::env::current_exe()?)
                    .args(["descendant", ready, leaked])
                    .spawn()?;
                while !std::path::Path::new(ready).exists() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            let parent = std::os::unix::process::parent_id().to_string();
            std::process::Command::new("kill")
                .args([signal, &parent])
                .status()?;
            let _ = read_frame(&mut input);
            return Ok(());
        }
        if hybrid {
            let mut entry = json!({
                "request_index": 0, "backend": backend, "kind": "temporal-satisfaction",
                "result": "proved", "certification": "trusted",
                "basis": {"type": "bounded-solver", "method": "delta-complete",
                    "horizon": {"numerator": "10", "denominator": "1"}, "jumps": 1,
                    "exhaustive": ["time"]},
            });
            if result == "malformed" {
                entry["basis"] = Value::Null;
            }
            if matches!(result.as_str(), "uncertified" | "certified") {
                entry["certification"] = json!(result);
            }
            let mut outcome = json!({
                "contract_version": CONTRACT, "capability_vocabulary": VOCABULARY,
                "results": [entry], "dispositions": [{"request_index":0,"disposition":"supported"}], "counterexamples": [],
                "artifacts": [], "accounting": [{"request_index":0,"settled_by":"result"}],
            });
            if result == "unknown-member" {
                outcome["unexpected"] = json!(true);
            }
            if matches!(result.as_str(), "refuted" | "false-refutation") {
                let rational = |value: &str| json!({"numerator": value, "denominator": "1"});
                let interval =
                    |value: &str| json!({"lower": rational(value), "upper": rational(value)});
                let velocity = if result == "refuted" { "0" } else { "6" };
                outcome["results"] = json!([{"request_index": 0, "backend": backend,
                    "kind": "temporal-satisfaction", "result": "refuted", "counterexample": 0}]);
                outcome["counterexamples"] = json!([{"request_index": 0, "backend": backend,
                    "counterexample": {"type": "hybrid-counterexample", "kind": "formula",
                        "trace": {"start": {"mode": "Moving", "time": interval("0"),
                            "enclosure": {"v": interval(velocity), "a": interval("1")}}, "jumps": []}}}]);
            }

            if result == "late" {
                let _ = read_frame(&mut input);
            }
            write_frame(
                &mut output,
                &json!({
                    "protocol": PROTOCOL, "id": envelope["id"], "kind": "result",
                    "body": outcome,
                }),
            )?;
            continue;
        }
        let items = body["request"]["items"]
            .as_array()
            .ok_or_else(|| io::Error::other("fixture request has no items"))?;
        let mut outcome = fsl_test_provider::outcome::outcome(backend, items, result);
        // `refuted` reports the integer 0 for the one parameter whose expanded
        // node identity the test passes in `FSL_TEST_PROVIDER_PARAMETER`.
        let parameter: Value = std::env::var("FSL_TEST_PROVIDER_PARAMETER")
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        let counterexamples: Vec<Value> = if result == "refuted" {
            body["request"]["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    let values = vec![json!({"parameter": parameter,
                        "value": {"type": "integer", "value": "0"}})];
                    json!({
                        "request_index": item["request_index"],
                        "backend": backend,
                        "counterexample": {"type": "assignments", "values": values},
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        outcome["counterexamples"] = json!(counterexamples);
        write_frame(
            &mut output,
            &json!({
                "protocol": PROTOCOL, "id": envelope["id"], "kind": "result",
                "body": outcome,
            }),
        )?;
    }
    Ok(())
}
