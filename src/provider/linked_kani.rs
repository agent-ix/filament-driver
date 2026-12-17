// SPDX-License-Identifier: AGPL-3.0-or-later
//! Linked execution of Codegen's checked value-rule harnesses.

use std::{fs, num::NonZeroU64, path::Path, time::Duration};

use filament_contract_codegen as cg;
use filament_exact::{Cancel, CancelCause};
use fsl_analyze::{
    analyze::{BackendTool, Engine, LinkedResultProvider, LinkedResultRegistrationRefusal},
    provider::{EntryValue, EntryValueDomain, EntryValueSlot, ProviderRequest, ProviderTarget},
};
use fsl_foundation::budget::{OutputAdmission, OutputAdmissionFailure};
use fsl_replay::ToolFailure;
use fsl_replay_base::{
    proof_result::{Certification, InconclusiveCause, ProofBasis, TerminalValue},
    result::terminal_data::IncompleteCause,
};
use fsl_route::request::RequirementItem;
use ix_trace_rs::implements;
use serde_json::{json, Value};

use crate::drive::checked_rule::{checked_occurrence, generate_checked_rule_selection};

/// The linked Kani provider used by the native prove command.
#[derive(Debug)]
pub struct KaniProofProvider;

/// Why the linked Kani proof provider could not be registered.
#[derive(Debug, thiserror::Error)]
pub enum KaniProofRegistrationError {
    /// The existing linked Kani manifest was refused.
    #[error(transparent)]
    Manifest(#[from] crate::DriverRefusal),
    /// FSL refused the engine registration.
    #[error(transparent)]
    Engine(#[from] LinkedResultRegistrationRefusal),
}

impl KaniProofProvider {
    /// Register the linked proof route using the capability descriptor used by generation.
    pub fn register(
        negotiation: &mut crate::AnalyzeNegotiation,
    ) -> Result<Engine, KaniProofRegistrationError> {
        let registry = crate::build_registry(&[crate::registry::kani_generation_manifest()])?;
        let descriptor = registry
            .descriptor(&fsl_foundation::BackendId::new("kani"))
            .expect("the built-in registry has the Kani descriptor")
            .clone()
            .with_options(
                [
                    "crate",
                    "toolchain",
                    "unwind",
                    "memory_bytes",
                    "wall_clock_ms",
                ]
                .into_iter()
                .map(|key| (key.to_owned(), String::new())),
            );
        let tool = BackendTool::new("filament-driver", crate::DRIVER_VERSION)
            .expect("the Driver name and version are nonempty");
        let engine = Engine::linked_results(descriptor.clone(), tool, Box::new(Self))?;
        negotiation.register_checked_kani(&descriptor);
        Ok(engine)
    }
}

impl LinkedResultProvider for KaniProofProvider {
    fn settle(
        &self,
        request: &ProviderRequest<'_>,
        cancel: &Cancel,
        output: &mut OutputAdmission,
    ) -> Result<Value, ToolFailure> {
        let mut results = Vec::new();
        let mut accounting = Vec::new();
        for (position, item) in request.items().iter().enumerate() {
            let count = request
                .entry_values(position)
                .map_or(0, <[EntryValue]>::len);
            let work = u64::try_from(count).unwrap_or(u64::MAX).saturating_add(1);
            output.admit_work(work).map_err(admission_failure)?;
            let result = execute_item(request, cancel, position, item)
                .ok_or(ToolFailure::MissingTerminalRecord)?;
            let record = json!({
                "request_index": position, "settled_by": "result",
                "tool": { "name": "filament-driver", "version": crate::DRIVER_VERSION }
            });
            admit_record(output, &result)?;
            admit_record(output, &record)?;
            results.push(result);
            accounting.push(record);
        }
        Ok(json!({
            "contract_version": "filament.backend-provider/v1",
            "capability_vocabulary": "filament.capability-kind/v1",
            "dispositions": [], "artifacts": [],
            "results": results, "counterexamples": [], "accounting": accounting
        }))
    }
}

fn admit_record(output: &mut OutputAdmission, row: &Value) -> Result<(), ToolFailure> {
    let bytes =
        fsl_foundation::canonical_json::encode(row).map_err(|_| ToolFailure::MalformedBody)?;
    output
        .admit_output_bytes(bytes.len())
        .map_err(admission_failure)
}

fn admission_failure(failure: OutputAdmissionFailure) -> ToolFailure {
    match failure {
        OutputAdmissionFailure::OutputBytes {
            limit,
            consumed,
            requested,
        } => ToolFailure::TotalBytes {
            limit,
            value: consumed.saturating_add(requested),
        },
        OutputAdmissionFailure::Work { .. } => ToolFailure::MissingTerminalRecord,
    }
}

fn execute_item(
    request: &ProviderRequest<'_>,
    cancel: &Cancel,
    position: usize,
    item: &RequirementItem,
) -> Option<Value> {
    let kind = fsl_semantics_check::check::capability_wire(item.kind());
    let terminal = |result, cause| terminal_row(position, kind, result, cause);
    let declined = || {
        let mut row = terminal("declined", json!({"type": "incomplete-input"}));
        row["diagnostic"] = json!({
            "code": "invalid_runtime_input", "cause": "missing-member",
            "detail": {"kind": "value-validity", "claim": item.occurrence().to_string()}
        });
        row
    };
    let failed = || terminal("failed", json!({"type": "tool-failure", "defect": "crash"}));
    let cancelled = |source| terminal("incomplete", cancelled_cause(source));
    if let Some(source) = cancel.cause() {
        return Some(cancelled(source));
    }
    let (Some(ProviderTarget::Value(target)), Some(package), Some(values)) = (
        request.targets().get(position),
        request.checked_package(),
        request.entry_values(position),
    ) else {
        return Some(declined());
    };
    if target.claim() != item.occurrence() {
        return Some(failed());
    }
    let Ok(occurrence) = checked_occurrence(package, target.claim(), position) else {
        return Some(declined());
    };
    let options = item.options();
    let memory_bytes = options
        .get("memory_bytes")
        .and_then(|value| value.parse().ok())
        .and_then(NonZeroU64::new);
    let wall_clock = options
        .get("wall_clock_ms")
        .and_then(|value| value.parse().ok())
        .map(Duration::from_millis);
    let unwind = match options.get("unwind").map(|value| value.parse()).transpose() {
        Ok(Some(bound)) => cg::kani::abi::KaniUnwind::Explicit(bound),
        Ok(None) => cg::kani::abi::KaniUnwind::ToolchainDefault,
        Err(_) => return Some(declined()),
    };
    let toolchain = options
        .get("toolchain")
        .map(Path::new)
        .filter(|path| path.is_absolute());
    let (Some(memory_bytes), Some(wall_clock), Some(toolchain)) =
        (memory_bytes, wall_clock, toolchain)
    else {
        return Some(declined());
    };
    let ceilings = cg::ProofCeilings {
        memory_bytes,
        wall_clock,
    };
    let name = target.function_name().render_dotted();
    let generated = {
        let Ok(mut budget) = request.native_join().lock() else {
            return Some(failed());
        };
        let mut context = cg::GenerationContext::new(&mut budget, cancel);
        generate_checked_rule_selection(
            &mut context,
            package,
            item,
            &name,
            &occurrence,
            ceilings,
            unwind,
        )
    };
    if let Some(source) = cancel.cause() {
        return Some(cancelled(source));
    }
    let Ok(Some(generated)) = generated else {
        return Some(declined());
    };
    let Some(cg::CheckedRuleHarness::ValueClause(harness)) = generated.checked_rule_harness(0)
    else {
        return preparation_refusal(
            generated.records(),
            position,
            &item.occurrence().to_string(),
        );
    };
    let Ok(evidence) = run_value_rule(harness, toolchain, cancel) else {
        return Some(failed());
    };
    if matches!(evidence.outcome, cg::KaniRunOutcome::Falsified { .. }) {
        // FSL must replay a linked assignment before admitting the settlement.
        return None;
    }
    let row = match cg::run_terminal_value(&evidence, None) {
        Ok(value) => value_result_row(position, value, || value_scope(harness, values)),
        Err(_) => failed(),
    };
    Some(row)
}

fn terminal_row(position: usize, kind: &str, result: &str, cause: Value) -> Value {
    json!({
        "request_index": position, "backend": "kani", "kind": kind,
        "result": result, "cause": cause
    })
}

fn cancelled_cause(source: CancelCause) -> Value {
    json!({
        "type": "cancelled",
        "source": match source {
            CancelCause::Requested => "requested",
            CancelCause::Deadline => "deadline",
        }
    })
}

#[implements("FSpec-FR-331-AC-8")]
fn value_result_row(
    position: usize,
    value: TerminalValue,
    effective_scope: impl FnOnce() -> Option<Vec<Value>>,
) -> Value {
    let terminal = |result, cause| terminal_row(position, "value-validity", result, cause);
    let failed = || terminal("failed", json!({"type": "tool-failure", "defect": "crash"}));
    match value {
        TerminalValue::Proved {
            basis: ProofBasis::Checks { success_checks },
            certification: Certification::Uncertified,
        } => {
            let Some(mut scope) = effective_scope() else {
                return failed();
            };
            scope.sort_by_cached_key(|entry| entry["locus"].to_string());
            json!({
                "request_index": position, "backend": "kani", "kind": "value-validity",
                "result": "proved", "basis": {"type": "bounded-proof", "checks": success_checks},
                "certification": "uncertified", "scope": scope
            })
        }
        TerminalValue::Inconclusive(InconclusiveCause::KaniVacuousProof) => {
            terminal("inconclusive", json!({"type": "kani_vacuous_proof"}))
        }
        TerminalValue::Incomplete(IncompleteCause::TimedOut) => {
            terminal("incomplete", json!({"type": "timed-out"}))
        }
        TerminalValue::Incomplete(IncompleteCause::Cancelled { source }) => {
            terminal("incomplete", cancelled_cause(source))
        }
        _ => failed(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[test]
    #[trace("FSpec-FR-331-AC-8", "TC-274")]
    fn vacuous_kani_result_is_typed_inconclusive() {
        let row = value_result_row(
            1,
            TerminalValue::Inconclusive(InconclusiveCause::KaniVacuousProof),
            || panic!("an inconclusive result has no proof scope"),
        );
        assert_eq!(
            row,
            json!({
                "request_index": 1, "backend": "kani", "kind": "value-validity",
                "result": "inconclusive", "cause": {"type": "kani_vacuous_proof"}
            })
        );
    }
}

fn preparation_refusal(
    records: &[cg::ObligationRecord],
    position: usize,
    claim: &str,
) -> Option<Value> {
    let [cg::ObligationRecord {
        disposition: cg::ObligationDisposition::Unsupported { reason },
        ..
    }] = records
    else {
        // RequiresBound and InvalidRequest need FSL's stage disposition reader.
        return None;
    };
    let preparation = serde_json::to_value(reason).ok()?;
    Some(json!({
        "request_index": position, "backend": "kani", "kind": "value-validity",
        "result": "unsupported", "diagnostic": {
            "code": "unsupported_projection", "cause": "unsupported-requested-capability",
            "detail": {"claim": claim, "preparation": preparation}
        }
    }))
}

fn run_value_rule(
    harness: &cg::KaniV2ClauseObligationHarness,
    toolchain: &Path,
    cancel: &Cancel,
) -> Result<cg::KaniExecutionEvidence, ()> {
    let directory = tempfile::tempdir().map_err(|_| ())?;
    let path = directory.path();
    fs::create_dir(path.join("src")).map_err(|_| ())?;
    fs::write(
        path.join("Cargo.toml"),
        "[package]\nname = \"filament-value-proof\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
    )
    .map_err(|_| ())?;
    fs::write(path.join("src/lib.rs"), &harness.rust.contents).map_err(|_| ())?;
    cg::execute_kani_obligation(&cg::KaniExecutionRequest {
        cancel,
        installation: &cg::KaniInstallation::new(toolchain),
        harness: cg::KaniExecutableHarness::from(harness),
        crate_directory: path,
        target_directory: &path.join("target"),
        home_directory: None,
    })
    .map_err(|_| ())
}

fn value_scope(
    harness: &cg::KaniV2ClauseObligationHarness,
    values: &[EntryValue],
) -> Option<Vec<Value>> {
    let scope = harness.identity.value_clause.as_ref()?;
    if scope.parameters.len() != values.len() {
        return None;
    }
    let mut rows = Vec::new();
    // The two producers retain the declaration order. FSL's value slots
    // label that position independently of Codegen's source parameter name.
    for (parameter, value) in scope
        .parameters
        .iter()
        .zip(values)
        .filter(|(_, value)| value.read())
    {
        let EntryValueDomain::Integer {
            lower: Some(_),
            upper: Some(_),
        } = value.domain()
        else {
            continue;
        };
        let EntryValueSlot::Parameter { locus, .. } = value.slot() else {
            return None;
        };
        if !value.members().is_empty() {
            return None;
        }
        let cg::SymbolicBounds::Integer { minimum, maximum } = parameter.bounds else {
            return None;
        };
        rows.push(json!({"kind": "effective-range", "locus": locus,
            "lower": minimum.to_string(), "upper": maximum.to_string()}));
    }
    Some(rows)
}
