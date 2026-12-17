// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver selection and generation for checked Kani rule occurrences.

use filament_contract_codegen as cg;
use filament_contract_model::{CheckedNodeId, CheckedPackageV2, CheckedTerm};
use fsl_route::request::RequirementItem;

/// Select and generate a Boolean value rule from its admitted expression occurrence.
///
/// The declaration is found by following the checked function body's typed
/// `body` reference. A caller name or the backend capability cannot select it.
pub(super) fn generate_value_rule(
    context: &mut cg::GenerationContext<'_>,
    package: &CheckedPackageV2,
    item: &RequirementItem,
    name: &str,
    occurrence: &cg::RequirementOccurrence,
    ceilings: cg::ProofCeilings,
    unwind: u32,
) -> Result<Option<cg::KaniObligationOutcome>, cg::KaniObligationError> {
    let Some(node) = package.node_kind(&occurrence.node_id) else {
        return Ok(None);
    };
    if !matches!(
        node,
        filament_contract_model::CheckedNodeKind::Expression(_)
    ) || item.kind() != filament_checked::model::capability::Capability::ValueValidity
        || !matches!(
            occurrence.role,
            filament_contract_model::CheckedOccurrenceRole::Claim
                | filament_contract_model::CheckedOccurrenceRole::Declaration
        )
    {
        return Ok(None);
    }
    let Some(declaration) = function_declaration_for_body(package, &occurrence.node_id) else {
        return generate_unsupported_rule(context, package, occurrence, name, ceilings, unwind)
            .map(Some);
    };
    let occurrence_ordinal = match u32::try_from(occurrence.ordinal) {
        Ok(ordinal) => ordinal,
        Err(_) => {
            return generate_unsupported_rule(context, package, occurrence, name, ceilings, unwind)
                .map(Some);
        }
    };
    let obligation = fsl_package_base::obligation_identity::ObligationIdentity::new(
        item.occurrence().node().clone(),
        None,
        occurrence_ordinal,
    );
    let selected = cg::SelectedCheckedRule {
        package,
        occurrence,
        name,
        kind: cg::CheckedRuleKind::ValueClause,
    }
    .with_inputs(cg::CheckedRuleInputs::ValueClause {
        declaration: &declaration,
        obligation: &obligation,
    });
    generate_checked_rule(context, &selected, ceilings, unwind).map(Some)
}

fn generate_unsupported_rule(
    context: &mut cg::GenerationContext<'_>,
    package: &CheckedPackageV2,
    occurrence: &cg::RequirementOccurrence,
    name: &str,
    ceilings: cg::ProofCeilings,
    unwind: u32,
) -> Result<cg::KaniObligationOutcome, cg::KaniObligationError> {
    let selected = cg::ObligationItem::CheckedRule(cg::SelectedCheckedRule {
        package,
        occurrence,
        name,
        kind: cg::CheckedRuleKind::Unsupported,
    });
    generate_checked_rule(context, &selected, ceilings, unwind)
}

/// Run one typed checked-rule item under the caller's budget and cancellation.
pub(super) fn generate_checked_rule(
    context: &mut cg::GenerationContext<'_>,
    item: &cg::ObligationItem<'_>,
    ceilings: cg::ProofCeilings,
    unwind: u32,
) -> Result<cg::KaniObligationOutcome, cg::KaniObligationError> {
    cg::negotiate_kani_native_obligations(
        context,
        &cg::KaniObligationRequest {
            ceilings,
            items: std::slice::from_ref(item),
            unwind,
        },
    )
}

/// Find the unique function declaration whose typed body reference selects `body`.
fn function_declaration_for_body(
    package: &CheckedPackageV2,
    body: &CheckedNodeId,
) -> Option<CheckedNodeId> {
    let mut selected = None;
    for node in &package.resolved_graph().nodes {
        if !matches!(
            package.node_kind(&node.node_id),
            Some(filament_contract_model::CheckedNodeKind::Function(_))
        ) {
            continue;
        }
        let Some(CheckedTerm::Aggregate { members, .. }) = package.term(&node.node_id) else {
            continue;
        };
        let references_body = members.iter().any(|member| {
            let CheckedTerm::Binding { name, value, .. } = member else {
                return false;
            };
            if name.kind() != filament_contract_model::CheckedBindingNameKind::Body {
                return false;
            }
            matches!(value.as_ref(), CheckedTerm::Reference { target } if target == body)
        });
        if !references_body {
            continue;
        }
        if selected.is_some() {
            return None;
        }
        selected = Some(node.node_id.clone());
    }
    selected
}
