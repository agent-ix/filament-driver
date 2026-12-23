// SPDX-License-Identifier: AGPL-3.0-or-later
//! Configured process providers for `fsl analyze`.
//!
//! Value providers map admitted result assignments to FSL verdicts. Hybrid
//! providers carry FSL's opaque request and result bytes through the same
//! started session. FSL owns negotiation, certificate admission and replay;
//! the driver closes each shared session after the run.

use std::sync::{Arc, Mutex};

use ix_trace_rs::implements;

#[cfg(test)]
#[path = "analyze_provider/provider_owner_adapter_tests.rs"]
mod provider_owner_adapter_tests;

use filament_checked::model::capability::Capability;
use filament_driver::{ProcessProviderRequest, ProcessProviderSession as _, ProviderManifest};
use filament_exact::Cancel;
use filament_exact::{Bounds, Integer, NodeKey, StorageBudget, Value};
use fsl_analyze::provider::{
    ExternalProvider, ProviderAnswer, ProviderRequest, ProviderTarget, ProviderVerdict,
    UnusableCounterexample,
};
use fsl_foundation::{BackendId, RequestIndex};
use fsl_package_base::wire_id::WireGraph;
use fsl_replay_base::proof_result::ToolFailure;
use fsl_replay_base::witness::WitnessValue;
use fsl_replay_engine::value_check::{ParameterDomain, ValueTarget};
use fsl_semantics_check::check::capability_from_wire;

use crate::process_provider::{
    adapter_outcome, Fr331ResultKind, ProcessProviderItemOutcome, ProcessProviderOutcome,
    TransportOutcome,
};

#[cfg(test)]
mod response_tests;

#[cfg(test)]
#[path = "analyze_provider/owner_stop_tests.rs"]
mod owner_stop_tests;

/// One started session, shared between FSL's engine and the driver, which
/// shuts it down once the run ends.
pub(crate) type SharedSession = Arc<Mutex<Option<crate::cli::CliProviderSession>>>;

/// A started process provider as FSL's external decision procedure.
pub(crate) struct SessionProvider {
    pub(crate) session: SharedSession,
    /// The FR-331 manifest snapshot of the registry the run negotiates
    /// against: the linked engines and every configured provider.
    pub(crate) manifest: Arc<[ProviderManifest]>,
}

impl std::fmt::Debug for SessionProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionProvider")
            .finish_non_exhaustive()
    }
}

/// One provider answer before FSL admits it: the provider-local index and
/// the capability kind it answers, with its verdict.
pub(crate) struct Answered {
    pub(crate) index: RequestIndex,
    pub(crate) kind: Capability,
    pub(crate) verdict: ProviderVerdict,
    pub(crate) plugin_input: Option<fsl_analyze::provider::ProviderPluginInput>,
}

impl ExternalProvider for SessionProvider {
    #[implements("FR-006-AC-30", "FR-006-AC-31", "FR-006-AC-32")]
    fn settle(
        &self,
        request: &ProviderRequest<'_>,
        cancel: &Cancel,
        output_admission: &mut fsl_foundation::budget::OutputAdmission,
    ) -> Result<Vec<ProviderAnswer>, fsl_foundation::budget::OutputAdmissionFailure> {
        let answered = self.exchange(request, cancel);
        output_admission
            .admit_projected_nodes(u64::try_from(answered.len()).unwrap_or(u64::MAX))?;
        for answer in &answered {
            if let ProviderVerdict::Refuted { counterexample } = &answer.verdict {
                output_admission.admit_projected_nodes(
                    u64::try_from(counterexample.len()).unwrap_or(u64::MAX),
                )?;
            }
        }
        Ok(admitted_answers(request, answered))
    }
}

impl SessionProvider {
    /// The answers of one exchange. A transport failure settles every routed
    /// item through the one `transport_outcome` mapping. Results are handed
    /// to FSL as the provider gave them, wrong-kind and unrouted ones
    /// included: FSL's result admission refuses them (FSpec FR-462-AC-4).
    #[implements(
        "FR-022-AC-15",
        "FR-006-AC-30",
        "FR-006-AC-31",
        "FR-006-AC-32",
        "FSpec-FR-305-AC-3",
        "FSpec-FR-462-AC-4"
    )]
    fn exchange(&self, request: &ProviderRequest<'_>, cancel: &Cancel) -> Vec<Answered> {
        let Ok(mut guard) = self.session.lock() else {
            return every_item(request, || tool_failed(ToolFailure::Crash));
        };
        let Some(session) = guard.as_mut() else {
            return every_item(request, || tool_failed(ToolFailure::Crash));
        };
        let results = match session.invoke(ProcessProviderRequest {
            request,
            manifest: &self.manifest,
            cancel,
        }) {
            Ok(results) => results,
            Err(error) => {
                return match adapter_outcome(&error, cancel) {
                    // The run's cancellation is charged to the handle, and
                    // FSL settles each item `incomplete` with its cause.
                    TransportOutcome::Cancelled { .. } => {
                        let _ = cancel.poll();
                        Vec::new()
                    }
                    TransportOutcome::TimedOut => every_item(request, || ProviderVerdict::TimedOut),
                    TransportOutcome::ToolFailure(cause) => {
                        every_item(request, || tool_failed(cause))
                    }
                };
            }
        };
        answered_results(request, &results)
    }
}

/// Preserve the provider's answer identities before FSL semantic admission.
#[implements("FR-006-AC-31", "FR-006-AC-32")]
fn answered_results(
    request: &ProviderRequest<'_>,
    results: &filament_driver::ProviderResults<ProcessProviderOutcome, String>,
) -> Vec<Answered> {
    let backend = request.backend();
    let exec = request.exec();
    let package = PackageGraph::new(request.package().bytes(), exec.bounds(), exec.builder());
    let route_exec = provider_route_exec(exec.bounds(), exec.builder());
    let mut answered: Vec<Answered> = request
        .items()
        .iter()
        .zip(request.targets())
        .map(|(item, target)| {
            let found = results
                .items
                .iter()
                .find(|result| result.request_index == item.index().get());
            let (kind, verdict, stopped_input) = match found {
                Some(result) => result_answer(item.kind(), result, target, backend, &package),
                None => (
                    item.kind(),
                    tool_failed(ToolFailure::MissingTerminalRecord),
                    None,
                ),
            };
            let plugin_input = stopped_input.or_else(|| {
                found.and_then(|_| owner_input(&route_exec, &results.items, item.index(), backend))
            });
            Answered {
                index: item.index(),
                kind,
                verdict,
                plugin_input,
            }
        })
        .collect();
    // A result naming no routed item follows the routed answers, so FSL's
    // admission cannot align the list and refuses it as unrouted.
    for result in results.items.iter().filter(|result| {
        !request
            .items()
            .iter()
            .any(|item| item.index().get() == result.request_index)
    }) {
        let kind = match &result.result {
            Ok(ProcessProviderOutcome {
                item:
                    ProcessProviderItemOutcome::Result {
                        capability_kind, ..
                    },
                ..
            }) => match capability_from_wire(capability_kind) {
                Ok(kind) => kind,
                Err(_) => return every_item(request, || tool_failed(ToolFailure::MalformedBody)),
            },
            _ => return every_item(request, || tool_failed(ToolFailure::MalformedBody)),
        };
        answered.push(Answered {
            index: RequestIndex::new(result.request_index),
            kind,
            verdict: ProviderVerdict::Unknown,
            plugin_input: None,
        });
    }
    answered
}

/// Adapt the request's shared evaluator owners to FSL's result-entry reader.
/// The cloned storage handle shares the same ledger, and `bounds` remains the
/// exact request-owned value and cancellation handle.
fn provider_route_exec<'a>(
    bounds: &'a Bounds,
    storage: &StorageBudget,
) -> fsl_foundation::exec::Exec<'a> {
    fsl_foundation::exec::Exec::route_root(
        bounds,
        fsl_foundation::exec::StorageOwner::new(storage.clone(), "storage.builder_bytes"),
    )
}

#[implements("FR-006-AC-31")]
fn tool_failed(cause: ToolFailure) -> ProviderVerdict {
    ProviderVerdict::ToolFailed { cause }
}

#[implements("FR-006-AC-30", "FR-006-AC-31")]
fn every_item(
    request: &ProviderRequest<'_>,
    verdict: impl Fn() -> ProviderVerdict,
) -> Vec<Answered> {
    request
        .items()
        .iter()
        .map(|item| Answered {
            index: item.index(),
            kind: item.kind(),
            verdict: verdict(),
            plugin_input: None,
        })
        .collect()
}

/// Pass FSL's owner-validated refusal terminal through its existing provider
/// input. The FR-331 routing projection owns dispatch; FSL owns terminal meaning.
#[implements(
    "FR-005-AC-11",
    "FR-006-AC-14",
    "FR-006-AC-16",
    "FR-006-AC-19",
    "FR-006-AC-21",
    "FR-006-AC-22",
    "FR-006-AC-23",
    "FR-006-AC-2",
    "FR-006-AC-15"
)]
fn owner_input(
    route_exec: &fsl_foundation::exec::Exec<'_>,
    results: &[filament_driver::ProviderItemResult<ProcessProviderOutcome, String>],
    index: RequestIndex,
    backend: &BackendId,
) -> Option<fsl_analyze::provider::ProviderPluginInput> {
    use fsl_analyze::provider::ProviderPluginInput;

    let outcome = results
        .iter()
        .find(|item| item.request_index == index.get())?
        .result
        .as_ref()
        .ok()?;
    let needs_owner = matches!(
        &outcome.item,
        ProcessProviderItemOutcome::Result {
            kind: Fr331ResultKind::Declined
                | Fr331ResultKind::Failed
                | Fr331ResultKind::Incomplete
                | Fr331ResultKind::Unsupported
                | Fr331ResultKind::Inconclusive,
            ..
        }
    );
    if !needs_owner {
        return None;
    }

    let received_index = u64::try_from(index.get()).ok()?;
    let response_results = outcome.response.get("results")?.as_array()?;
    let (result_index, entry) = response_results.iter().enumerate().find(|(_, entry)| {
        entry
            .get("request_index")
            .and_then(serde_json::Value::as_u64)
            == Some(received_index)
            && entry.get("backend").and_then(serde_json::Value::as_str) == Some(backend.as_str())
    })?;
    let received = entry
        .get("result")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if entry.get("result").and_then(serde_json::Value::as_str) == Some("inconclusive") {
        if let Some(kind) = entry
            .get("cause")
            .and_then(|cause| cause.get("type"))
            .and_then(serde_json::Value::as_str)
        {
            if let Err(refusal) = fsl_replay::read_plugin_cause_kind(kind) {
                let result_index = fsl_analyze::provider::ProviderResultArrayOffset::new(
                    response_results,
                    result_index,
                )?;
                return Some(ProviderPluginInput::ResultRefusal {
                    refusal,
                    result_index,
                    received: kind.to_owned(),
                });
            }
        }
    }
    let owner_entry = match fsl_replay::planner::read_result_entry(
        entry,
        index.get(),
        fsl_replay::planner::ProviderParty::ThirdParty,
        route_exec,
    ) {
        Ok(Ok(entry)) => entry,
        Ok(Err(refusal)) => {
            return Some(ProviderPluginInput::EntryRefusal { refusal, received });
        }
        Err(stop) => return Some(stopped_input(stop)),
    };

    let diagnostic = owner_entry.diagnostic.as_ref().and_then(fr272_diagnostic);
    let value = owner_entry.record.into_value();
    match value {
        value @ (fsl_replay::TerminalValue::Declined { .. }
        | fsl_replay::TerminalValue::Failed
        | fsl_replay::TerminalValue::Incomplete(_)
        | fsl_replay::TerminalValue::Inconclusive(_)
        | fsl_replay::TerminalValue::Unsupported(_)
        | fsl_replay::TerminalValue::ToolFailed(_)) => Some(ProviderPluginInput::Terminal {
            value: Box::new(value),
            diagnostic: diagnostic.map(Box::new),
        }),
        _ => None,
    }
}

/// Project the owner's FR-272 diagnostic without inventing absent fields.
#[implements("FR-006-AC-16", "FR-006-AC-22")]
fn fr272_diagnostic(value: &serde_json::Value) -> Option<fsl_replay::OutcomeDiagnostic> {
    let diagnostic = value.as_object()?;
    let cause = diagnostic.get("cause")?.as_str()?;
    let code = diagnostic.get("code")?.as_str()?;
    let details = diagnostic.get("detail")?.as_object()?.clone();
    Some(
        fsl_replay::OutcomeDiagnostic::new(Some(cause), code, None, "").with_details(Some(details)),
    )
}

/// The kind a result answers and the verdict it gives the routed item.
///
/// A result of another capability kind than the item's keeps the kind it
/// names, so FSL refuses it as unadvertised. A reader refusal, an unknown
/// kind label or an unreadable refutation is a malformed body.
#[implements("FR-006-AC-31", "FR-006-AC-32")]
fn result_answer(
    item_kind: Capability,
    result: &filament_driver::ProviderItemResult<ProcessProviderOutcome, String>,
    target: &ProviderTarget<'_>,
    backend: &BackendId,
    package: &PackageGraph<'_>,
) -> (
    Capability,
    ProviderVerdict,
    Option<fsl_analyze::provider::ProviderPluginInput>,
) {
    let malformed = || (item_kind, tool_failed(ToolFailure::MalformedBody), None);
    let Ok(outcome) = &result.result else {
        return malformed();
    };
    let (capability_kind, kind) = match &outcome.item {
        ProcessProviderItemOutcome::Result {
            capability_kind,
            kind,
        } => (capability_kind, *kind),
        // A disposition settles no claim.
        ProcessProviderItemOutcome::Disposition => {
            return (item_kind, ProviderVerdict::Unknown, None);
        }
        ProcessProviderItemOutcome::SupportedWithoutResult => {
            return (
                item_kind,
                tool_failed(ToolFailure::MissingTerminalRecord),
                None,
            );
        }
    };
    let Ok(answered) = capability_from_wire(capability_kind) else {
        return malformed();
    };
    if answered != item_kind {
        return (answered, ProviderVerdict::Unknown, None);
    }
    if kind == Fr331ResultKind::Proved {
        let entry = outcome.response["results"].as_array().and_then(|entries| {
            entries.iter().find(|entry| {
                entry["request_index"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    == Some(result.request_index)
            })
        });
        let Some(entry) = entry else {
            return malformed();
        };
        if entry
            .get("basis")
            .is_none_or(|basis| fsl_replay::read_plugin_basis(basis).is_err())
            || fsl_replay::read_plugin_certification(
                entry.get("certification"),
                fsl_route::ProviderParty::ThirdParty,
            )
            .is_err()
        {
            return malformed();
        }
    }
    let index = RequestIndex::new(result.request_index);
    let verdict = match (target, kind) {
        (ProviderTarget::Value(_), Fr331ResultKind::Proved) => Some(ProviderVerdict::Proved),
        (ProviderTarget::Value(target), Fr331ResultKind::Refuted) => {
            match counterexample(index, backend, target, &outcome.response, package) {
                Ok(verdict) => verdict,
                Err(stop) => {
                    return (
                        answered,
                        ProviderVerdict::Unknown,
                        Some(stopped_input(stop)),
                    );
                }
            }
        }
        (ProviderTarget::Composition(_), Fr331ResultKind::Proved) => Some(ProviderVerdict::Proved),
        // FSL owns the explicit no-replay settlement for composition.
        (ProviderTarget::Composition(_), Fr331ResultKind::Refuted) => {
            Some(ProviderVerdict::Refuted {
                counterexample: Vec::new(),
            })
        }
        // This adapter reads no assignment for a contract target, and a
        // result of another kind decides nothing.
        _ => return (answered, ProviderVerdict::Unknown, None),
    };
    match verdict {
        Some(verdict) => (answered, verdict, None),
        None => malformed(),
    }
}

fn stopped_input(stop: filament_exact::Stop) -> fsl_analyze::provider::ProviderPluginInput {
    fsl_analyze::provider::ProviderPluginInput::Terminal {
        value: Box::new(fsl_replay::TerminalValue::Incomplete(
            fsl_replay::IncompleteCause::KernelStopped(stop),
        )),
        diagnostic: None,
    }
}

/// The package graph of one exchange, parsed on first use and shared by every
/// refuted item of the exchange.
struct PackageGraph<'a> {
    bytes: &'a [u8],
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
    graph: std::cell::OnceCell<Result<WireGraph, GraphReadError>>,
}

enum GraphReadError {
    Stop(filament_exact::Stop),
    Invalid,
}

impl<'a> PackageGraph<'a> {
    const fn new(bytes: &'a [u8], bounds: &'a Bounds, storage: &'a StorageBudget) -> Self {
        Self {
            bytes,
            bounds,
            storage,
            graph: std::cell::OnceCell::new(),
        }
    }

    fn get(&self) -> Result<&WireGraph, Unreadable> {
        match self.graph.get_or_init(|| {
            WireGraph::read_package_bytes_bounded(self.bytes, self.bounds, self.storage).map_err(
                |error| match error {
                    fsl_package_base::wire_id::BoundedWireGraphError::Stop(stop) => {
                        GraphReadError::Stop(stop)
                    }
                    fsl_package_base::wire_id::BoundedWireGraphError::Graph(_) => {
                        GraphReadError::Invalid
                    }
                },
            )
        }) {
            Ok(graph) => Ok(graph),
            Err(GraphReadError::Stop(stop)) => Err(Unreadable::Stopped(stop.clone())),
            Err(GraphReadError::Invalid) => Err(Unreadable::Unusable(
                UnusableCounterexample::PackageGraphUnreadable,
            )),
        }
    }
}

/// The provider's reported assignment, in the claim's parameter order, from
/// the `counterexamples` entry of the item's request index and backend.
///
/// A provider that reports no entry has no refutation to read, and a
/// malformed witness is no refutation (FSL FR-281): neither says more. A
/// well-formed entry the driver cannot map to the claim's parameters is handed
/// to FSL as a candidate that is no assignment of the target, which FSL
/// settles `inconclusive` with cause `replay-parity` in the result document
/// (FSL `confirm_reported`); no text of the provider's reaches any stream.
fn counterexample(
    index: RequestIndex,
    backend: &BackendId,
    target: &ValueTarget<'_>,
    response: &serde_json::Value,
    package: &PackageGraph<'_>,
) -> Result<Option<ProviderVerdict>, filament_exact::Stop> {
    let Some(wanted) = u64::try_from(index.get()).ok() else {
        return Ok(None);
    };
    let Some(entry) = response
        .get("counterexamples")
        .and_then(serde_json::Value::as_array)
        .and_then(|entries| {
            entries.iter().find(|entry| {
                entry
                    .get("request_index")
                    .and_then(serde_json::Value::as_u64)
                    == Some(wanted)
                    && entry.get("backend").and_then(serde_json::Value::as_str)
                        == Some(backend.as_str())
            })
        })
    else {
        return Ok(None);
    };
    let parameters: Vec<ClaimParameter> = target
        .parameters()
        .iter()
        .map(|parameter| ClaimParameter {
            key: parameter.wire(),
            kind: ParameterKind::of(parameter.domain()),
        })
        .collect();
    match assignment_values(entry, package, &parameters) {
        Ok(values) => Ok(Some(ProviderVerdict::Refuted {
            counterexample: values,
        })),
        Err(Unreadable::Malformed) => Ok(None),
        // FSL settles the item `inconclusive`/`replay-parity` without replay
        // and writes the typed reason as the item's diagnostic (FSL FR-290).
        Err(Unreadable::Unusable(reason)) => Ok(Some(ProviderVerdict::RefutedUnusable { reason })),
        Err(Unreadable::Stopped(stop)) => Err(stop),
    }
}

/// One parameter of the claim, as the assignment mapping checks it.
struct ClaimParameter {
    key: NodeKey,
    kind: ParameterKind,
}

/// The kind of value a claim parameter takes from a provider's assignment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParameterKind {
    Boolean,
    Integer,
    /// A domain the value-validity arm does not read an assignment for.
    Other,
}

impl ParameterKind {
    fn of(domain: &ParameterDomain) -> Self {
        match domain {
            ParameterDomain::Boolean => Self::Boolean,
            ParameterDomain::Integers(_) | ParameterDomain::Unbounded => Self::Integer,
            _ => Self::Other,
        }
    }

    fn admits(self, value: &Value) -> bool {
        matches!(
            (self, value),
            (Self::Boolean, Value::Boolean(_))
                | (Self::Integer, Value::Integer(_))
                | (Self::Other, _)
        )
    }
}

/// Why a provider's counterexample entry gives no refutation.
#[derive(Debug)]
enum Unreadable {
    /// The provider's own data is malformed: not a refutation, nothing more.
    Malformed,
    /// Well-formed data the driver cannot map to the claim. The reason is
    /// FSL's closed FR-290 set; it never carries text the provider supplied.
    Unusable(UnusableCounterexample),
    /// Owner-bounded package/result decoding stopped; keep the original stop.
    Stopped(filament_exact::Stop),
}

/// The runtime values of the provider's assignments, one per claim
/// `parameters` entry in order.
///
/// FSL writes node ids in the document-held form (`{"node": i}` index
/// segments into the package graph, FSpec FR-322) and the provider answers in
/// that form, while the assignment reader and the target parameters compare
/// structural keys, so each id is resolved against the package graph first.
///
/// # Errors
///
/// [`Unreadable::Malformed`] for an unreadable assignment; [`Unreadable::Unusable`]
/// for an unreadable package graph, an id that does not resolve, a node that is
/// not a parameter of the claim, a claim parameter the provider assigns no value,
/// or a value that is not of its parameter's kind (a value that is neither
/// an `Integer` nor a `Boolean` is of the wrong kind: FSL FR-290 reasons).
fn assignment_values(
    entry: &serde_json::Value,
    package: &PackageGraph<'_>,
    parameters: &[ClaimParameter],
) -> Result<Vec<Value>, Unreadable> {
    let entry = structural_entry(entry, package)?;
    let assignments =
        match fsl_replay_certificate_check::proof_result::plugin_read::read_plugin_assignments(
            &entry,
            package.bounds,
            package.storage,
        ) {
            Ok(Ok(assignments)) => assignments,
            Ok(Err(_)) => return Err(Unreadable::Malformed),
            Err(stop) => return Err(Unreadable::Stopped(stop)),
        };
    if assignments.iter().any(|assignment| {
        !parameters
            .iter()
            .any(|parameter| parameter.key == assignment.parameter)
    }) {
        return Err(Unreadable::Unusable(
            UnusableCounterexample::AssignmentNotClaimParameter,
        ));
    }
    let mut assigned = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        let assignment = assignments
            .iter()
            .find(|assignment| assignment.parameter == parameter.key)
            .ok_or(Unreadable::Unusable(
                UnusableCounterexample::ClaimParameterUnassigned,
            ))?;
        assigned.push((parameter.kind, &assignment.value));
    }
    assigned
        .into_iter()
        .map(|(kind, assigned)| {
            value(assigned, package.bounds, package.storage)
                .map_err(Unreadable::Stopped)?
                .filter(|value| kind.admits(value))
                .ok_or(Unreadable::Unusable(
                    UnusableCounterexample::ParameterValueKindMismatch,
                ))
        })
        .collect()
}

/// The runtime value of an assignment over the provider arm's `Integer`
/// and `Boolean` parameters (FSL FR-495).
fn value(
    value: &WitnessValue,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<Option<Value>, filament_exact::Stop> {
    match value {
        WitnessValue::Integer(integer) => Ok(Some(Value::Integer(Integer::from(*integer)))),
        WitnessValue::ExactInteger(integer) => {
            Ok(Some(Value::Integer(integer.checked_copy(bounds, storage)?)))
        }
        WitnessValue::Boolean(boolean) => Ok(Some(Value::Boolean(*boolean))),
        _ => Ok(None),
    }
}

/// An opaque hybrid exchange sharing the driver's admitted session lifetime.
pub(crate) struct HybridSessionProvider {
    pub(crate) session: SharedSession,
}

impl fsl_analyze::analyze::HybridProcessExchange for HybridSessionProvider {
    fn exchange(
        &self,
        request: &[u8],
        cancel: &Cancel,
    ) -> Result<Vec<u8>, fsl_analyze::analyze::HybridExchangeError> {
        let crash = || {
            fsl_analyze::analyze::HybridExchangeError::ToolFailure(
                fsl_replay_base::proof_result::ToolFailure::Crash,
            )
        };
        let mut guard = self.session.lock().map_err(|_| crash())?;
        let session = guard.as_mut().ok_or_else(crash)?;
        session.exchange_hybrid(request, cancel)
    }
}

impl std::fmt::Debug for HybridSessionProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HybridSessionProvider")
            .finish_non_exhaustive()
    }
}

/// `entry` with each assignment's `parameter` resolved from its document-held
/// form to the structural node key of the package graph.
fn structural_entry(
    entry: &serde_json::Value,
    package: &PackageGraph<'_>,
) -> Result<serde_json::Value, Unreadable> {
    let mut entry = entry.clone();
    if let Some(values) = entry
        .get_mut("counterexample")
        .and_then(|counterexample| counterexample.get_mut("values"))
        .and_then(serde_json::Value::as_array_mut)
    {
        for assignment in values {
            // A parameter that is no node id is the reader's to refuse as malformed.
            if let Some(parameter) = assignment.get_mut("parameter").filter(|p| p.is_object()) {
                *parameter = package
                    .get()?
                    .structural_value_bounded(parameter, package.bounds, package.storage)
                    .map_err(|error| match error {
                        fsl_package_base::wire_id::BoundedWireGraphError::Stop(stop) => {
                            Unreadable::Stopped(stop)
                        }
                        fsl_package_base::wire_id::BoundedWireGraphError::Graph(_) => {
                            Unreadable::Unusable(UnusableCounterexample::NodeIdUnresolved)
                        }
                    })?;
            }
        }
    }
    Ok(entry)
}

/// Wrap `answered` as FSL's provider answers, in the order given. An answer
/// whose index FSL cannot account aborts the whole conversion.
#[implements("FR-006-AC-32")]
pub(crate) fn answers(
    answered: Vec<Answered>,
) -> Result<Vec<ProviderAnswer>, fsl_replay::outcome::accounting::AccountingError> {
    answered
        .into_iter()
        .map(|answer| {
            let mut provider_answer =
                ProviderAnswer::new(answer.index, answer.kind, answer.verdict)?;
            if let Some(input) = answer.plugin_input {
                provider_answer = provider_answer.with_plugin_input(input);
            }
            Ok(provider_answer)
        })
        .collect()
}

#[implements("FR-006-AC-31", "FR-006-AC-32")]
fn admitted_answers(request: &ProviderRequest<'_>, answered: Vec<Answered>) -> Vec<ProviderAnswer> {
    match answers(answered) {
        Ok(answers) => answers,
        Err(_) => {
            // Reject every received answer. If even the owner's routed indices
            // cannot account failure records, FSL fails the whole missing batch.
            answers(every_item(request, || {
                tool_failed(ToolFailure::MalformedBody)
            }))
            .unwrap_or_default()
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod tests {
    use super::{
        assignment_values, ClaimParameter, PackageGraph, ParameterKind, Unreadable,
        UnusableCounterexample,
    };
    use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
    use filament_exact::{Integer, NodeKey, Value};
    use fsl_foundation::SourceIdentity;
    use fsl_replay_base::limits::spine_limits::SpineLimits;
    use fsl_replay_spine::spine::{check, parse, select, DependencyInput, ParseRequest};
    use ix_trace_rs::trace;

    /// The emitted package of one function over two `Integer` parameters, with
    /// the package JSON's node ids of those parameters.
    fn package() -> (Vec<u8>, Vec<serde_json::Value>) {
        let source = "language \"ix:native\" edition \"1-draft\";\n\
            profile v = \"filament.value.complete/v1\";\n\
            function odd using v(n: Integer, m: Integer): Boolean pure { n = m }\n";
        let limits = SpineLimits::default();
        let cancel = Cancel::new();
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = StorageBudget::new(
            StorageClass::Workspace,
            fsl_foundation::Setting::StorageBuilderBytes
                .default_bound()
                .expect("FSL publishes a default builder-storage bound"),
        );
        let identity = SourceIdentity::new("test", "held");
        let parsed = parse(
            &ParseRequest {
                source: &identity,
                path: "held.fsl",
                bytes: source.as_bytes(),
            },
            limits.source,
            &cancel,
        )
        .expect("parse")
        .into_value();
        let packages = fsl_model_intake::package_input(Vec::<&[u8]>::new(), &bounds, &storage)
            .expect("no models");
        let selected = select(&parsed, &packages, limits.model, &bounds, &storage)
            .expect("select")
            .into_value();
        let checked = check::<fsl_package_write::UseEmissionBudget>(
            &parsed,
            fsl_replay_spine::spine::UnitCheckOptions::new(
                "held".to_owned(),
                &selected,
                &DependencyInput::default(),
                limits,
                &bounds,
                &storage,
            ),
        )
        .expect("check")
        .into_value();
        let emission =
            fsl_replay_engine::spine::package(&checked, limits.package, &cancel).expect("emit");
        let bytes = emission.value().package().bytes().to_vec();
        let wire: serde_json::Value = serde_json::from_slice(&bytes).expect("package JSON");
        let parameters: Vec<serde_json::Value> = wire["semantic_graph"]["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .filter(|node| node["semantic_form"] == "parameter")
            .map(|node| node["node_id"].clone())
            .collect();
        assert_eq!(parameters.len(), 2, "two parameter nodes");
        (bytes, parameters)
    }

    fn entry(parameters: &[&serde_json::Value]) -> serde_json::Value {
        let values: Vec<_> = parameters
            .iter()
            .map(|parameter| {
                serde_json::json!({"parameter": parameter,
                    "value": {"type": "integer", "value": "0"}})
            })
            .collect();
        serde_json::json!({"request_index": 0, "backend": "p", "counterexample": {
            "type": "assignments", "values": values}})
    }

    fn owner() -> (Bounds, StorageBudget) {
        let bounds = Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            Cancel::new(),
        );
        let storage = StorageBudget::new(
            StorageClass::Workspace,
            fsl_foundation::Setting::StorageBuilderBytes
                .default_bound()
                .expect("FSL publishes a default builder-storage bound"),
        );
        (bounds, storage)
    }

    fn key_of(
        bytes: &[u8],
        id: &serde_json::Value,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> NodeKey {
        let graph = fsl_package_base::wire_id::WireGraph::read_package_bytes_bounded(
            bytes, bounds, storage,
        )
        .expect("package graph");
        let structural = graph
            .structural_value_bounded(id, bounds, storage)
            .expect("structural id");
        fsl_foundation::node_wire::node_key_from_json(&structural, bounds, storage)
            .expect("node key")
    }

    fn claim(keys: &[NodeKey]) -> Vec<ClaimParameter> {
        keys.iter()
            .map(|key| ClaimParameter {
                key: key.clone(),
                kind: ParameterKind::Integer,
            })
            .collect()
    }

    fn unusable(result: Result<Vec<Value>, Unreadable>) -> UnusableCounterexample {
        match result {
            Err(Unreadable::Unusable(reason)) => reason,
            other => panic!("expected an unusable counterexample, got {other:?}"),
        }
    }

    /// Trace: FR-022-AC-9; a provider assignment naming the parameter by its
    /// document-held id is read as the refutation's value.
    #[trace("TC-036", "FR-022-AC-9")]
    #[test]
    fn a_held_form_parameter_is_read_as_a_refutation() {
        let (bytes, parameters) = package();
        let (bounds, storage) = owner();
        let graph = PackageGraph::new(&bytes, &bounds, &storage);
        let claim = claim(&[key_of(&bytes, &parameters[0], &bounds, &storage)]);
        let values = assignment_values(&entry(&[&parameters[0]]), &graph, &claim)
            .expect("the assignment is read");
        assert!(
            matches!(values.as_slice(), [Value::Integer(value)] if *value == Integer::from(0_i64)),
            "{values:?}"
        );
    }

    /// Trace: FR-022-AC-13; an assignment naming a node that is not a
    /// parameter of the claim, or no node of the package, is unusable with
    /// FSL's typed reason.
    #[trace("TC-036", "FR-022-AC-13")]
    #[test]
    fn an_assignment_naming_another_node_is_unusable_with_a_reason() {
        let (bytes, parameters) = package();
        let (bounds, storage) = owner();
        let graph = PackageGraph::new(&bytes, &bounds, &storage);
        let claim = claim(&[key_of(&bytes, &parameters[0], &bounds, &storage)]);
        let reason = unusable(assignment_values(&entry(&[&parameters[1]]), &graph, &claim));
        assert_eq!(reason, UnusableCounterexample::AssignmentNotClaimParameter);
        let outside = serde_json::json!({"ordinal": 0, "package": "held", "path": ["value", {"node": 999_999}]});
        let reason = unusable(assignment_values(&entry(&[&outside]), &graph, &claim));
        assert_eq!(reason, UnusableCounterexample::NodeIdUnresolved);
    }

    /// Trace: FR-022-AC-13; a claim parameter the provider assigns no value is
    /// named apart from an assignment to a node that is no parameter.
    #[trace("TC-036", "FR-022-AC-13")]
    #[test]
    fn a_claim_parameter_without_an_assignment_is_unusable_with_its_own_reason() {
        let (bytes, parameters) = package();
        let (bounds, storage) = owner();
        let graph = PackageGraph::new(&bytes, &bounds, &storage);
        let claim = claim(&[
            key_of(&bytes, &parameters[0], &bounds, &storage),
            key_of(&bytes, &parameters[1], &bounds, &storage),
        ]);
        let reason = unusable(assignment_values(&entry(&[&parameters[0]]), &graph, &claim));
        assert_eq!(reason, UnusableCounterexample::ClaimParameterUnassigned);
    }

    /// Trace: FR-022-AC-13; an assigned value of another kind than its
    /// parameter is unusable with its own reason, after an unassigned
    /// parameter by FSL FR-290's priority.
    #[trace("TC-036", "FR-022-AC-13")]
    #[test]
    fn a_value_of_the_wrong_kind_is_unusable_with_its_own_reason() {
        let (bytes, parameters) = package();
        let (bounds, storage) = owner();
        let graph = PackageGraph::new(&bytes, &bounds, &storage);
        let keys = [
            key_of(&bytes, &parameters[0], &bounds, &storage),
            key_of(&bytes, &parameters[1], &bounds, &storage),
        ];
        let boolean = |parameter: &serde_json::Value| serde_json::json!({"parameter": parameter, "value": {"type": "boolean", "value": true}});
        let entry = serde_json::json!({"request_index": 0, "backend": "p", "counterexample": {
        "type": "assignments", "values": [
            boolean(&parameters[0]),
            serde_json::json!({"parameter": parameters[1],
                "value": {"type": "integer", "value": "0"}}),
        ]}});
        let reason = unusable(assignment_values(&entry, &graph, &claim(&keys)));
        assert_eq!(reason, UnusableCounterexample::ParameterValueKindMismatch);
        let mixed = [
            ClaimParameter {
                key: keys[0].clone(),
                kind: ParameterKind::Boolean,
            },
            ClaimParameter {
                key: keys[1].clone(),
                kind: ParameterKind::Integer,
            },
        ];
        let values = assignment_values(&entry, &graph, &mixed).expect("each kind matches");
        assert_eq!(values.len(), 2);
        let both_missing = unusable(assignment_values(
            &self::entry(&[&parameters[1]]),
            &graph,
            &mixed,
        ));
        assert_eq!(
            both_missing,
            UnusableCounterexample::ClaimParameterUnassigned
        );
    }

    /// Trace: FR-022-AC-13; a provider id carrying an ESC byte and ten
    /// thousand characters reaches no reason: the reason is one of FSL's
    /// closed spellings.
    #[trace("TC-036", "FR-022-AC-13")]
    #[test]
    fn provider_text_never_reaches_a_reason() {
        let (bytes, parameters) = package();
        let (bounds, storage) = owner();
        let graph = PackageGraph::new(&bytes, &bounds, &storage);
        let claim = claim(&[key_of(&bytes, &parameters[0], &bounds, &storage)]);
        let hostile = format!("held\u{1b}[31m{}", "A".repeat(10_000));
        let ids = [
            serde_json::json!({"ordinal": 0, "package": hostile, "path": ["value", {"node": 999_999}]}),
            serde_json::json!({"ordinal": 0, "package": "held", "path": ["value", {"node": 999_999}, hostile]}),
        ];
        for id in &ids {
            let reason = unusable(assignment_values(&entry(&[id]), &graph, &claim));
            assert_eq!(reason, UnusableCounterexample::NodeIdUnresolved);
            assert_eq!(reason.as_str(), "node-id-unresolved");
        }
    }
}
