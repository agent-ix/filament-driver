// SPDX-License-Identifier: AGPL-3.0-or-later
//! Controls for structural response admission and exact pre-admission identities.

use super::*;
use ix_trace_rs::trace;
use serde_json::json;

fn received(
    request: &ProviderRequest<'_>,
    mode: &str,
) -> Result<filament_driver::ProviderResults<ProcessProviderOutcome, String>, String> {
    let items: Vec<_> = request.items().iter().map(|item| json!({
        "request_index":item.index().get(), "kind":fsl_semantics_check::check::capability_wire(item.kind())
    })).collect();
    let response = fsl_test_provider::outcome::outcome(request.backend().as_str(), &items, mode);
    crate::process_provider::convert_fr331_response(response, request.backend())
}

#[trace("FR-006-AC-31", "FR-022-AC-9")]
#[test]
fn complete_proof_and_undecided_bodies_keep_their_results() {
    crate::test_support::with_provider_request(|request| {
        let proved = answered_results(
            request,
            &received(request, "proved").expect("complete owner-schema proof"),
        );
        assert_eq!(proved.len(), 1);
        assert!(matches!(proved[0].verdict, ProviderVerdict::Proved));
        let undecided = answered_results(
            request,
            &received(request, "undecided").expect("complete owner-schema undecided response"),
        );
        assert!(matches!(undecided[0].verdict, ProviderVerdict::Unknown));
        assert!(received(request, "malformed-proof").is_err());
    });
}

#[trace("FR-006-AC-32", "FSpec-FR-462-AC-4")]
#[test]
fn extra_result_keeps_its_actual_index_and_kind_before_fsl_admission() {
    crate::test_support::with_provider_request(|request| {
        let answers = answered_results(
            request,
            &received(request, "unrouted").expect("schema-valid extra result"),
        );
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0].kind, Capability::ValueValidity);
        assert!(matches!(answers[0].verdict, ProviderVerdict::Proved));
        assert_eq!(answers[1].index.get(), 7);
        assert_eq!(answers[1].kind, Capability::OperationContract);
        assert_eq!(request.items()[0].kind(), Capability::ValueValidity);
    });
}

#[trace("FR-006-AC-31", "FR-006-AC-32")]
#[test]
#[cfg(target_pointer_width = "64")]
fn accounting_range_failure_never_retains_a_partial_proof() {
    crate::test_support::with_provider_request(|request| {
        assert!(received(request, "out-of-range").is_err());
        let received_max =
            received(request, "maximum-unrouted").expect("adjacent legal wire count");
        let retained = answered_results(request, &received_max);
        assert_eq!(retained.len(), 2);
        assert_eq!(retained[1].index.get(), 9_007_199_254_740_991);
        assert_eq!(retained[1].kind, Capability::OperationContract);
        let invalid = vec![
            Answered {
                index: request.items()[0].index(),
                kind: Capability::ValueValidity,
                verdict: ProviderVerdict::Proved,
                plugin_input: None,
            },
            Answered {
                index: RequestIndex::new(9_007_199_254_740_992),
                kind: Capability::OperationContract,
                verdict: ProviderVerdict::Unknown,
                plugin_input: None,
            },
        ];
        assert!(
            answers(invalid).is_err(),
            "construction must fail the whole list"
        );
    });
}

#[trace("FR-006-AC-31", "FSpec-FR-462-AC-4")]
#[test]
fn one_missing_routed_result_preserves_the_other_answer() {
    crate::test_support::with_provider_request_items(true, |request| {
        assert_eq!(request.items().len(), 2);
        for mode in ["missing-result", "supported-without-result"] {
            let answers = answered_results(
                request,
                &received(request, mode).expect("structurally valid received batch"),
            );
            assert_eq!(answers.len(), 2);
            assert!(matches!(answers[0].verdict, ProviderVerdict::Proved));
            assert_eq!(answers[0].index, request.items()[0].index());
            assert_eq!(answers[1].index, request.items()[1].index());
            assert!(matches!(
                answers[1].verdict,
                ProviderVerdict::ToolFailed {
                    cause: ToolFailure::MissingTerminalRecord
                }
            ));
        }
    });
}
