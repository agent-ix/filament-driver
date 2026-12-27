// SPDX-License-Identifier: AGPL-3.0-or-later
//! Strict structural FR-331 admission using the published contract owner's schema.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use filament_driver::{Candidate, ProviderItemResult, ProviderResults};
use fsl_foundation::BackendId;
use ix_trace_rs::implements;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Fr331ResultKind, ProcessProviderItemOutcome, ProcessProviderOutcome};

fn schema(path: &str) -> Result<Value, String> {
    let bytes = filament_specification::published_file(path)
        .ok_or_else(|| format!("the published provider contract has no `{path}`"))?;
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

#[implements("FR-006-AC-31")]
fn validator() -> Result<&'static jsonschema::Validator, String> {
    static VALIDATOR: OnceLock<Result<jsonschema::Validator, String>> = OnceLock::new();
    VALIDATOR
        .get_or_init(|| {
            let registry = jsonschema::Registry::new()
                .add(
                    "urn:filament:checked-package:v2",
                    schema("proposals/checked-package-v2/schema.json")?,
                )
                .map_err(|error| error.to_string())?
                .add(
                    "urn:filament:backend-provider:v1",
                    schema("proposals/backend-provider-v1/schema.json")?,
                )
                .map_err(|error| error.to_string())?
                .prepare()
                .map_err(|error| error.to_string())?;
            jsonschema::options()
                .with_registry(&registry)
                .build(&json!({"$ref":"urn:filament:backend-provider:v1#/$defs/OutcomeStage"}))
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Partial projection after the complete owner schema has checked every member.
#[derive(Deserialize)]
struct ResultEntry {
    request_index: u64,
    backend: String,
    kind: String,
    result: Fr331ResultKind,
}

#[implements("FR-006-AC-31", "FR-006-AC-32")]
fn index(value: u64) -> Result<usize, String> {
    if value > fsl_analyze::provider::ProviderLimits::MAX_VALUE {
        return Err(format!(
            "the provider's request index {value} exceeds the wire count range"
        ));
    }
    usize::try_from(value).map_err(|_| {
        format!("the provider's request index {value} cannot be indexed on this platform")
    })
}

#[implements(
    "FR-006-AC-18",
    "FR-006-AC-19",
    "FR-006-AC-31",
    "FR-006-AC-32",
    "FR-006-AC-37"
)]
pub(super) fn retain_fr331_response(
    response: Value,
    backend: &BackendId,
) -> Result<ProviderResults<ProcessProviderOutcome, String>, String> {
    if let Some(position) = response
        .get("accounting")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .position(|entry| entry.get("cross_check_tool").is_some())
        })
    {
        return Err(format!(
            "the provider's outcome is invalid at /accounting/{position}/cross_check_tool: \
             only the authenticated linked SMT route can report an alternate tool"
        ));
    }
    validator()?.validate(&response).map_err(|error| {
        format!(
            "the provider's outcome is invalid at {}: {error}",
            error.instance_path()
        )
    })?;
    let response = Arc::new(response);
    let list = |member: &str| {
        response
            .get(member)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("the provider's outcome has no `{member}` list"))
    };
    let mut items = Vec::new();
    let mut results = BTreeSet::new();
    for value in list("results")? {
        let entry: ResultEntry =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        let request_index = index(entry.request_index)?;
        if !results.insert(request_index) {
            return Err(format!(
                "the provider answered request {request_index} more than once"
            ));
        }
        items.push(ProviderItemResult::new(
            request_index,
            Candidate::new(BackendId::new(entry.backend)),
            Ok(ProcessProviderOutcome {
                item: ProcessProviderItemOutcome::Result {
                    capability_kind: entry.kind,
                    kind: entry.result,
                },
                response: Arc::clone(&response),
            }),
        ));
    }
    let mut dispositions = BTreeSet::new();
    for value in list("dispositions")? {
        let request_index = index(
            value["request_index"]
                .as_u64()
                .ok_or("a disposition has no request index")?,
        )?;
        if !dispositions.insert(request_index) {
            return Err(format!(
                "the provider gave request {request_index} more than one disposition"
            ));
        }
        if results.contains(&request_index) && value["disposition"] != "supported" {
            return Err(format!(
                "the provider returned a result for request {request_index} without a supported disposition"
            ));
        }
        // A supported disposition and its result are one item, not two answers.
        if !results.contains(&request_index) {
            items.push(ProviderItemResult::new(
                request_index,
                Candidate::new(backend.clone()),
                Ok(ProcessProviderOutcome {
                    item: if value["disposition"] == "supported" {
                        ProcessProviderItemOutcome::SupportedWithoutResult
                    } else {
                        ProcessProviderItemOutcome::Disposition
                    },
                    response: Arc::clone(&response),
                }),
            ));
        }
    }
    let mut accounting = BTreeSet::new();
    for value in list("accounting")? {
        let request_index = index(
            value["request_index"]
                .as_u64()
                .ok_or("accounting has no request index")?,
        )?;
        if !accounting.insert(request_index)
            || !dispositions.contains(&request_index)
            || (value["settled_by"] == "result") != results.contains(&request_index)
        {
            return Err(format!(
                "the provider's accounting does not join request {request_index}'s disposition and result"
            ));
        }
    }
    if results.iter().any(|index| !dispositions.contains(index)) || dispositions != accounting {
        return Err(
            "the provider's outcome leaves a result or disposition without its accounting"
                .to_owned(),
        );
    }
    items.sort_by_key(|item| item.request_index);
    Ok(ProviderResults { items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
    use fsl_foundation::exec::{Exec, StorageOwner};
    use fsl_foundation::{setting, Setting};
    use fsl_replay::planner::{read_result_entry, ProviderParty};
    use fsl_replay::{DeclineCode, TerminalValue};
    use ix_trace_rs::trace;

    fn complete() -> Value {
        fsl_test_provider::outcome::outcome(
            "fsl.test",
            &[json!({"request_index":0,"kind":"value-validity"})],
            "proved",
        )
    }

    #[trace("FR-006-AC-15")]
    #[test]
    fn sparse_result_array_retains_its_request_identity() {
        let items = [
            json!({"request_index":0,"kind":"value-validity"}),
            json!({"request_index":1,"kind":"value-validity"}),
        ];
        let response =
            fsl_test_provider::outcome::outcome("fsl.test", &items, "sparse-cause-replay-parity");
        let results = response["results"].as_array().expect("one sparse result");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["request_index"], 1);

        let retained = retain_fr331_response(response, &BackendId::new("fsl.test"))
            .unwrap_or_else(|error| panic!("the sparse fixture is valid FR-331: {error}"));
        assert_eq!(retained.items.len(), 2);
        assert_eq!(retained.items[0].request_index, 0);
        assert_eq!(retained.items[1].request_index, 1);
        assert!(matches!(
            retained.items[0].result.as_ref().unwrap().item,
            ProcessProviderItemOutcome::Disposition
        ));
        let second = retained.items[1].result.as_ref().unwrap();
        assert!(matches!(
            &second.item,
            ProcessProviderItemOutcome::Result {
                capability_kind,
                kind: Fr331ResultKind::Inconclusive,
            } if capability_kind == "value-validity"
        ));
        assert_eq!(second.response["results"][0]["request_index"], 1);
        assert_eq!(
            second.response["results"][0]["cause"]["type"],
            "replay-parity"
        );
    }

    #[trace("FR-006-AC-31")]
    #[test]
    fn closed_outcome_roles_reject_malformed_proofs_before_retention() {
        let backend = BackendId::new("fsl.test");
        assert_eq!(
            retain_fr331_response(complete(), &backend)
                .expect("complete proof and supported disposition join")
                .items
                .len(),
            1
        );
        for member in ["basis", "certification"] {
            let mut malformed = complete();
            malformed["results"][0]
                .as_object_mut()
                .unwrap()
                .remove(member);
            assert!(
                retain_fr331_response(malformed, &backend).is_err(),
                "missing {member}"
            );
        }
        for member in ["artifacts", "accounting", "dispositions"] {
            let mut malformed = complete();
            malformed.as_object_mut().unwrap().remove(member);
            assert!(
                retain_fr331_response(malformed, &backend).is_err(),
                "missing {member}"
            );
        }
        let mut malformed = complete();
        malformed["dispositions"][0]["backend"] = json!("fsl.test");
        assert!(
            retain_fr331_response(malformed, &backend).is_err(),
            "a disposition has no backend member"
        );
        let mut malformed = complete();
        malformed["dispositions"][0]["disposition"] = json!("requires-bound");
        assert!(
            retain_fr331_response(malformed, &backend).is_err(),
            "a result cannot settle a non-supported disposition"
        );
    }

    #[trace("FR-006-AC-31")]
    #[test]
    fn disposition_only_accounting_is_not_a_second_result() {
        let mut body = complete();
        body["results"] = json!([]);
        body["dispositions"][0]["disposition"] = json!("requires-bound");
        body["accounting"][0]["settled_by"] = json!("disposition");
        let retained = retain_fr331_response(body, &BackendId::new("fsl.test"))
            .expect("valid disposition-only terminal role");
        assert_eq!(retained.items.len(), 1);
        assert!(matches!(
            &retained.items[0].result.as_ref().unwrap().item,
            ProcessProviderItemOutcome::Disposition
        ));
    }

    /// Valid request-body refusals remain provider data, including their
    /// diagnostics; FSL's reader supplies the typed terminal value.
    #[trace("FR-006-AC-18", "FR-006-AC-19")]
    #[test]
    fn request_body_refusals_retain_the_owner_result_and_diagnostic() {
        for result in ["declined", "failed"] {
            let diagnostic = json!({
                "code":"invalid_runtime_input", "cause":"invalid-value",
                "detail":{"node":"vv.narrow", "kind":"value-validity"}
            });
            let items = [json!({"request_index":7,"kind":"value-validity"})];
            let mut response = fsl_test_provider::outcome::outcome("fsl.test", &items, result);
            response["results"][0]["backend"] = json!("agent-ix/provider/refusal");
            let cancel = Cancel::new();
            let bounds = Bounds::new(setting::default_value_limits(), cancel);
            let storage = StorageBudget::new(
                StorageClass::Workspace,
                Setting::StorageBuilderBytes
                    .default_bound()
                    .expect("FSL publishes a default builder-storage bound"),
            );
            let route_owner =
                Exec::route_root(&bounds, StorageOwner::new(storage, "storage.builder_bytes"));
            let owner = read_result_entry(
                &response["results"][0],
                7,
                ProviderParty::ThirdParty,
                &route_owner,
            )
            .expect("the refusal fixture did not stop at its bound")
            .expect("the refusal fixture is valid at the owning FSL boundary");
            assert_eq!(owner.diagnostic, Some(diagnostic));
            let retained = retain_fr331_response(response.clone(), &BackendId::new("fsl.test"))
                .expect("valid owner result is retained");
            let [item] = retained.items.as_slice() else {
                panic!("one routed item");
            };
            assert_eq!(item.request_index, 7);
            assert_eq!(item.backend.id().as_str(), "agent-ix/provider/refusal");
            let outcome = item
                .result
                .as_ref()
                .expect("not a synthesized host failure");
            assert_eq!(*outcome.response, response);
            if result == "declined" {
                assert!(matches!(
                    owner.record.value(),
                    TerminalValue::Declined {
                        code: DeclineCode::Fsl(fsl_foundation::Code::InvalidRuntimeInput),
                        ..
                    }
                ));
            } else {
                assert!(matches!(owner.record.value(), TerminalValue::Failed));
            }
        }
    }
}
