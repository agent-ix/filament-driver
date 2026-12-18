// SPDX-License-Identifier: AGPL-3.0-or-later
//! Execution provider exchange and admission, shared by native and process adapters.
//!
//! The owning evaluator supplies the typed semantic payloads and checks their
//! meaning. This boundary joins items and validates the structural paid prefix.

use std::collections::{BTreeMap, BTreeSet};

use filament_exact::{Cancel, CancelCause};
use ix_trace_rs::implements;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Format {
    #[serde(rename = "filament.execution-provider/v1")]
    Execution,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum AccountingIdentity {
    #[serde(rename = "filament.value.accounting/v2")]
    Coarse,
}

/// An ordered batch of the owner's admitted execution inputs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionBatch<E, I, P> {
    format: Format,
    accounting_identity: AccountingIdentity,
    items: Vec<ExecutionItem<E, I, P>>,
}

impl<E, I, P> ExecutionBatch<E, I, P> {
    /// Bind the inputs to the sole execution exchange format and accounting identity.
    #[implements("FR-008-AC-3")]
    pub fn new(items: Vec<ExecutionItem<E, I, P>>) -> Result<Self, IndexError> {
        validate_indices(items.iter().map(|item| item.request_index))?;
        Ok(Self {
            format: Format::Execution,
            accounting_identity: AccountingIdentity::Coarse,
            items,
        })
    }

    /// The items in the caller's request order.
    pub fn items(&self) -> &[ExecutionItem<E, I, P>] {
        &self.items
    }
}

/// The owner-supplied identity and execution inputs of one requested entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionItem<E, I, P> {
    /// The original request index, independent of reply order.
    pub request_index: u64,
    /// Exact owner-supplied prepared entry binding.
    pub entry: E,
    /// Owner's admitted arguments, limits and other execution inputs.
    pub input: I,
    /// Paid snapshot before the first reported grant.
    pub initial_paid: P,
}

/// One committed logical grant in the owner's reference order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedGrant<G, P> {
    /// Zero-based ordinal in the paid prefix of this item.
    pub ordinal: u64,
    /// Exact typed owner grant data.
    pub record: G,
    /// Owner's immutable paid snapshot after this grant.
    pub paid: P,
}

/// Typed terminal data. A stopped evaluation cannot contain a completed value.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Terminal<O, S> {
    /// Owner's completed, undefined or otherwise ordinarily settled outcome.
    Settled {
        /// Exact typed outcome.
        outcome: O,
    },
    /// Owner's typed stop at the denied or fixed pending event.
    Stopped {
        /// Exact typed stop data.
        stop: S,
    },
}

/// The two different stages at which the selected entry can settle.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ExecutionSettlement<G, P, O, S, L, F> {
    /// Evaluation data produced by the owner's logical cursor.
    Evaluated {
        /// Successful grants, in the canonical event order.
        grants: Vec<CommittedGrant<G, P>>,
        /// Length of the paid event prefix at settlement.
        prefix_length: u64,
        /// Paid snapshot at settlement, unchanged for a denied or cancelled event.
        paid: P,
        /// The typed outcome or stop supplied by the owner.
        terminal: Terminal<O, S>,
        /// Located losses supplied by the owner.
        losses: Vec<L>,
    },
    /// Preparation stopped before logical evaluation.
    PreparationFailed {
        /// Owner's typed preparation failure, including unavailable tool or target.
        failure: F,
    },
}

/// A reply item travels with its original request index and entry identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionReplyItem<E, R> {
    /// Request index from the corresponding input item.
    pub request_index: u64,
    /// Exact prepared entry binding from that input.
    pub entry: E,
    /// Owner-supplied execution settlement.
    pub settlement: R,
}

/// One execution provider body, with no semantic policy selector.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionReply<E, R> {
    format: Format,
    accounting_identity: AccountingIdentity,
    items: Vec<ExecutionReplyItem<E, R>>,
}

impl<E, R> ExecutionReply<E, R> {
    /// Construct the provider reply. Admission checks item completeness and identity.
    pub fn new(items: Vec<ExecutionReplyItem<E, R>>) -> Self {
        Self {
            format: Format::Execution,
            accounting_identity: AccountingIdentity::Coarse,
            items,
        }
    }
}

/// Invalid index in an input or response body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IndexError {
    /// An index cannot round-trip in the canonical JSON integer range.
    #[error("request index {0} is outside the wire count range")]
    OutOfRange(u64),
    /// Two records share one request index.
    #[error("duplicate request index {0}")]
    Duplicate(u64),
}

#[implements("FR-008-AC-3")]
fn validate_indices(indices: impl Iterator<Item = u64>) -> Result<(), IndexError> {
    let mut seen = BTreeSet::new();
    for index in indices {
        if index > fsl_analyze::provider::ProviderLimits::MAX_VALUE {
            return Err(IndexError::OutOfRange(index));
        }
        if !seen.insert(index) {
            return Err(IndexError::Duplicate(index));
        }
    }
    Ok(())
}

/// Admission failure invalidating the complete reply body.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum AdmissionError<V> {
    /// The caller cancelled before publication.
    #[error("execution exchange cancelled: {0:?}")]
    Cancelled(CancelCause),
    /// The request or response contains invalid indices.
    #[error(transparent)]
    Index(#[from] IndexError),
    /// Reply to an index not in the request.
    #[error("unrequested execution result at index {0}")]
    Unexpected(u64),
    /// Reply entry identity differs from the admitted request.
    #[error("wrong execution entry at index {0}")]
    WrongEntry(u64),
    /// Logical prefix has an ordinal gap, inconsistent length or unequal final snapshot.
    #[error("inconsistent paid prefix at index {0}")]
    PaidPrefix(u64),
    /// The evaluator rejected the typed logical or preparation data.
    #[error("owner rejected execution result {index}: {cause}")]
    Owner {
        /// Original request index.
        index: u64,
        /// Owner's rejection data.
        cause: V,
    },
}

/// Each original request has an admitted reply or a typed missing terminal record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemAdmission<'a, E, R> {
    /// Exact original reply after all records in the body have passed admission.
    Answered(&'a ExecutionReplyItem<E, R>),
    /// The provider omitted this requested item.
    MissingTerminalRecord {
        /// Original request index.
        request_index: u64,
    },
}

/// Borrowed admitted items for one execution batch, in request order.
pub type AdmittedExecution<'a, E, G, P, O, S, L, F> =
    Vec<ItemAdmission<'a, E, ExecutionSettlement<G, P, O, S, L, F>>>;

/// Complete execution reply admission, or the typed reason publication failed.
pub type ExecutionAdmissionResult<'a, E, G, P, O, S, L, F, V> =
    Result<AdmittedExecution<'a, E, G, P, O, S, L, F>, AdmissionError<V>>;

#[implements("FR-008-AC-4")]
fn prefix_matches<G, P: Eq, O, S, L, F>(
    initial: &P,
    settlement: &ExecutionSettlement<G, P, O, S, L, F>,
) -> bool {
    let ExecutionSettlement::Evaluated {
        grants,
        prefix_length,
        paid,
        ..
    } = settlement
    else {
        return true;
    };
    u64::try_from(grants.len()) == Ok(*prefix_length)
        && grants
            .iter()
            .enumerate()
            .all(|(index, grant)| u64::try_from(index) == Ok(grant.ordinal))
        && grants.last().map_or(initial, |grant| &grant.paid) == paid
}

/// Admit an execution reply with the owning evaluator's required semantic check.
///
/// The checker receives the complete original records, including every grant,
/// the stop or outcome, losses and caller inputs. It validates the actual
/// accounting schedule and semantic payload, which this carrier cannot infer.
/// Successful admission returns borrowed records in request order and never
/// reconstructs an owner result. The checker is a validation-only operation;
/// a body failure publishes no settlements.
#[implements("FR-008-AC-3", "FR-008-AC-4", "FR-008-AC-5")]
pub fn admit_execution_reply<'a, E: Eq, I, P: Eq, G, O, S, L, F, V>(
    request: &ExecutionBatch<E, I, P>,
    reply: &'a ExecutionReply<E, ExecutionSettlement<G, P, O, S, L, F>>,
    cancel: &Cancel,
    mut check_owner: impl FnMut(
        &ExecutionItem<E, I, P>,
        &ExecutionSettlement<G, P, O, S, L, F>,
    ) -> Result<(), V>,
) -> ExecutionAdmissionResult<'a, E, G, P, O, S, L, F, V> {
    let check_cancel = || {
        cancel
            .cause()
            .map_or(Ok(()), |cause| Err(AdmissionError::Cancelled(cause)))
    };
    check_cancel()?;
    validate_indices(request.items.iter().map(|item| item.request_index))?;
    validate_indices(reply.items.iter().map(|item| item.request_index))?;
    let requested: BTreeMap<_, _> = request
        .items
        .iter()
        .map(|item| (item.request_index, item))
        .collect();
    let mut answered = BTreeMap::new();
    for item in &reply.items {
        check_cancel()?;
        let index = item.request_index;
        let expected = requested
            .get(&index)
            .ok_or(AdmissionError::Unexpected(index))?;
        if item.entry != expected.entry {
            return Err(AdmissionError::WrongEntry(index));
        }
        answered.insert(index, item);
    }
    let mut admitted = Vec::with_capacity(request.items.len());
    for expected in &request.items {
        check_cancel()?;
        let index = expected.request_index;
        let Some(item) = answered.get(&index) else {
            admitted.push(ItemAdmission::MissingTerminalRecord {
                request_index: index,
            });
            continue;
        };
        if !prefix_matches(&expected.initial_paid, &item.settlement) {
            return Err(AdmissionError::PaidPrefix(index));
        }
        let checked = check_owner(expected, &item.settlement);
        check_cancel()?;
        checked.map_err(|cause| AdmissionError::Owner { index, cause })?;
        admitted.push(ItemAdmission::Answered(*item));
    }
    check_cancel()?;
    Ok(admitted)
}

#[cfg(test)]
mod tests {
    use super::{
        admit_execution_reply, AdmissionError, CommittedGrant, ExecutionBatch, ExecutionReply,
        ExecutionReplyItem, ExecutionSettlement, Terminal,
    };
    use filament_exact::Cancel;

    fn request() -> ExecutionBatch<&'static str, (), u64> {
        ExecutionBatch::new(vec![super::ExecutionItem {
            request_index: 0,
            entry: "entry",
            input: (),
            initial_paid: 0,
        }])
        .expect("the fixture request index is valid")
    }

    fn stopped_reply(
        grants: Vec<CommittedGrant<(), u64>>,
        prefix_length: u64,
        paid: u64,
    ) -> ExecutionReply<&'static str, ExecutionSettlement<(), u64, (), &'static str, (), ()>> {
        ExecutionReply::new(vec![ExecutionReplyItem {
            request_index: 0,
            entry: "entry",
            settlement: ExecutionSettlement::Evaluated {
                grants,
                prefix_length,
                paid,
                terminal: Terminal::Stopped { stop: "work-limit" },
                losses: Vec::new(),
            },
        }])
    }

    #[test]
    fn refuses_prefix_length_larger_than_grant_count() {
        let reply = stopped_reply(
            vec![CommittedGrant {
                ordinal: 0,
                record: (),
                paid: 1,
            }],
            3,
            1,
        );

        let result =
            admit_execution_reply(&request(), &reply, &Cancel::new(), |_, _| Ok::<(), ()>(()));

        assert_eq!(result, Err(AdmissionError::PaidPrefix(0)));
    }

    #[test]
    fn refuses_zero_grant_stop_with_paid_snapshot_changed_from_initial() {
        let reply = stopped_reply(Vec::new(), 0, 1);

        let result =
            admit_execution_reply(&request(), &reply, &Cancel::new(), |_, _| Ok::<(), ()>(()));

        assert_eq!(result, Err(AdmissionError::PaidPrefix(0)));
    }
}
