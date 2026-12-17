// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver selection and generation for checked Kani rule occurrences.

use filament_contract_codegen as cg;
use filament_contract_model::{CheckedNodeId, CheckedPackageV2, CheckedTerm};
use fsl_route::request::RequirementItem;

/// Project FSL's exact item occurrence into Codegen's corresponding source key.
///
/// The package structural-key resolver and the occurrence role conversion are
/// shared with Driver's normal request lowering; this does not infer an
/// occurrence from a node alone or mint a new ordinal.
pub(crate) fn checked_occurrence(
    package: &CheckedPackageV2,
    occurrence: &filament_semantic_value::provenance::OccurrenceKey,
    request_index: usize,
) -> Result<cg::RequirementOccurrence, crate::DriverRefusal> {
    let occurrence = super::contract_occurrence(package, occurrence, request_index)?;
    Ok(cg::RequirementOccurrence::from(&occurrence))
}

/// A rule selected from one admitted checked occurrence, before generation runs.
///
/// Keep the producer identity and exact selected occurrence with the selector
/// result so multiple Driver entry points can invoke the same Codegen boundary.
pub(super) enum CheckedRuleSelection<'a> {
    ValueClause {
        package: &'a CheckedPackageV2,
        occurrence: &'a cg::RequirementOccurrence,
        name: &'a str,
        declaration: CheckedNodeId,
        obligation: fsl_package_base::obligation_identity::ObligationIdentity,
    },
    Unsupported {
        package: &'a CheckedPackageV2,
        occurrence: &'a cg::RequirementOccurrence,
        name: &'a str,
    },
}

/// Select and generate a supported checked rule from its admitted occurrence.
///
/// The declaration is found by following the checked function body's typed
/// `body` reference. A caller name or the backend capability cannot select it.
pub(crate) fn generate_checked_rule_selection(
    context: &mut cg::GenerationContext<'_>,
    package: &CheckedPackageV2,
    item: &RequirementItem,
    name: &str,
    occurrence: &cg::RequirementOccurrence,
    ceilings: cg::ProofCeilings,
    unwind: u32,
) -> Result<Option<cg::KaniObligationOutcome>, cg::KaniObligationError> {
    let Some(selected) = select_checked_rule(package, item, name, occurrence) else {
        return Ok(None);
    };
    generate_selected_checked_rule(context, &selected, ceilings, unwind).map(Some)
}

/// Select a typed checked rule from the exact admitted item and occurrence.
///
/// Kinds that need producer or binding inputs absent from the current generate
/// boundary are selected as typed refusals, so they cannot fall through scalar
/// lowering. They must not be selected from a caller name or reminted identity.
pub(super) fn select_checked_rule<'a>(
    package: &'a CheckedPackageV2,
    item: &RequirementItem,
    name: &'a str,
    occurrence: &'a cg::RequirementOccurrence,
) -> Option<CheckedRuleSelection<'a>> {
    let Some(node) = package.node_kind(&occurrence.node_id) else {
        return None;
    };
    if !matches!(node, filament_contract_model::CheckedNodeKind::Expression(_))
        || !matches!(
            occurrence.role,
            filament_contract_model::CheckedOccurrenceRole::Claim
                | filament_contract_model::CheckedOccurrenceRole::Declaration
        )
    {
        return None;
    }
    match item.kind() {
        filament_checked::model::capability::Capability::ValueValidity => {}
        filament_checked::model::capability::Capability::OperationContract => {
            // The public generate producer currently supplies the checked package and
            // exact requirement occurrence, but not the V2 clause claim or BoundItem
            // needed for Condition, Frame, or Invariant inputs. Refuse through the
            // typed checked-rule route so this item cannot fall through scalar lowering.
            return Some(CheckedRuleSelection::Unsupported {
                package,
                occurrence,
                name,
            });
        }
        _ => return None,
    }
    let Some(declaration) = function_declaration_for_body(package, &occurrence.node_id) else {
        return Some(CheckedRuleSelection::Unsupported {
            package,
            occurrence,
            name,
        });
    };
    let obligation = match fsl_package_base::obligation_identity::ObligationIdentity::from_claim_occurrence(
        item.occurrence(),
    ) {
        Ok(obligation) => obligation,
        Err(_) => {
            return Some(CheckedRuleSelection::Unsupported {
                package,
                occurrence,
                name,
            });
        }
    };
    Some(CheckedRuleSelection::ValueClause {
        package,
        occurrence,
        name,
        declaration,
        obligation,
    })
}

/// Generate a previously selected rule using the common typed Codegen call.
pub(super) fn generate_selected_checked_rule(
    context: &mut cg::GenerationContext<'_>,
    selected: &CheckedRuleSelection<'_>,
    ceilings: cg::ProofCeilings,
    unwind: u32,
) -> Result<cg::KaniObligationOutcome, cg::KaniObligationError> {
    match selected {
        CheckedRuleSelection::ValueClause {
            package,
            occurrence,
            name,
            declaration,
            obligation,
        } => {
            let selected = cg::SelectedCheckedRule {
                package,
                occurrence,
                name,
                kind: cg::CheckedRuleKind::ValueClause,
            }
            .with_inputs(cg::CheckedRuleInputs::ValueClause {
                declaration,
                obligation,
            });
            generate_checked_rule(context, &selected, ceilings, unwind)
        }
        CheckedRuleSelection::Unsupported {
            package,
            occurrence,
            name,
        } => {
            let selected = cg::ObligationItem::CheckedRule(cg::SelectedCheckedRule {
                package,
                occurrence,
                name,
                kind: cg::CheckedRuleKind::Unsupported,
            });
            generate_checked_rule(context, &selected, ceilings, unwind)
        }
    }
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
