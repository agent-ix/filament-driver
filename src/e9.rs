// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned execution of Codegen-prepared E-9 replay requests.

use filament_contract_codegen::replay::e9::{
    FrameReplayRequest, FunctionReplayRequest, ReplayE9Result, StateClauseReplayRequest,
};
use filament_contract_codegen::replay::retained_frame::{
    prepare_retained_frame, RetainedFrameReplayError, RetainedFrameReplayRequest,
};
use filament_contract_codegen::replay::state_clause::{
    StateClauseReplayError, StateClauseReplayPreparation,
};
use filament_contract_codegen::replay::CallerLimits;
use filament_exact::{Bounds, Cancel};
use fsl_foundation::budget::OutputAdmission;
use fsl_replay::{FrameReplayResult, ReplayRefusal, ReplayRequestWire};
use fsl_replay_base::witness::{FrameCounterexample, WitnessPacket};
use ix_trace_rs::implements;

/// Runs a Codegen-prepared function request through FSL's E-9 replay entrypoint.
///
/// The output budget and cancellation handle belong to the caller and are used unchanged.
///
/// # Errors
/// Returns FSL's typed replay refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn replay_function_e9(
    request: FunctionReplayRequest,
    output_owner: &mut OutputAdmission,
    cancel: &Cancel,
) -> Result<ReplayE9Result, ReplayRefusal> {
    let (wire, model_packages, bounds, storage, replay_limits, _envelope) = request.into_parts();
    let bounds = caller_bounds(&bounds, cancel);
    let decoded = fsl_replay::decode_replay_request(wire, replay_limits);
    let mut context =
        fsl_replay_spine::route::route_ctx_with_owner(&bounds, (*storage).clone(), cancel);
    context.poll().map_err(ReplayRefusal::Stopped)?;
    let result = fsl_replay::replay(fsl_replay::ReplayJob::new(
        decoded,
        &model_packages,
        replay_limits,
        &mut context,
        output_owner,
        &storage,
    ))?;
    Ok(ReplayE9Result::Function(Box::new(result)))
}

/// Runs a Codegen-prepared frame request through FSL's E-9 replay entrypoint.
///
/// # Errors
/// Returns FSL's typed replay refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn replay_frame_e9(
    request: FrameReplayRequest,
    cancel: &Cancel,
) -> Result<ReplayE9Result, ReplayRefusal> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits, _unranged) =
        request.into_parts();
    let bounds = caller_bounds(&bounds, cancel);
    fsl_replay::replay_frame(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        cancel,
    )
    .map(|result| ReplayE9Result::Frame(Box::new(result)))
}

/// The request's value limits under the caller's cancellation handle.
///
/// FSL observes cancellation through the handle its `Bounds` carry, not through the separate
/// `&Cancel` argument of its replay entrypoints.
fn caller_bounds(limits: &Bounds, cancel: &Cancel) -> Bounds {
    Bounds::new(limits.limits().clone(), cancel.clone())
}

/// Prepares a retained frame replay request under the caller's selected grants.
#[implements("FR-009-AC-31")]
pub fn prepare_retained_frame_e9(
    wire: ReplayRequestWire,
    packet: WitnessPacket<FrameCounterexample>,
    caller: &CallerLimits,
    cancel: &Cancel,
) -> Result<RetainedFrameReplayRequest, RetainedFrameReplayError> {
    prepare_retained_frame(wire, packet, caller, cancel)
}

/// Runs a prepared retained frame request through FSL's E-9 replay entrypoint.
#[implements("FR-009-AC-31")]
pub fn replay_retained_frame_e9(
    request: RetainedFrameReplayRequest,
    cancel: &Cancel,
) -> Result<ReplayE9Result, ReplayRefusal> {
    let (wire, model_packages, envelope, replay_limits, bounds, storage) = request.into_parts();
    let bounds = caller_bounds(&bounds, cancel);
    fsl_replay::replay_frame(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        cancel,
    )
    .map(|result: FrameReplayResult| ReplayE9Result::Frame(Box::new(result)))
}

/// Runs FSL's state-clause witness derivation and returns Codegen's validated E-9 request.
///
/// This uses the request wire, normalized packages, envelope, and replay limits supplied by the
/// caller's prepared Codegen context. The derivation runs under the caller's cancellation handle;
/// FSL's derivation entrypoint accepts no output-admission handle.
///
/// # Errors
/// Returns Codegen's typed state-clause refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn derive_state_clause_e9_request(
    preparation: StateClauseReplayPreparation,
    cancel: &Cancel,
) -> Result<StateClauseReplayRequest, StateClauseReplayError> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits) =
        preparation.derivation_parts();
    let bounds = caller_bounds(&bounds, cancel);
    let derived = fsl_replay::derive_state_clause_witness(
        wire,
        model_packages,
        envelope,
        replay_limits,
        &bounds,
        &storage,
        cancel,
    );
    preparation.with_derived_witness(derived)
}

/// Runs a Codegen-prepared state-clause request through FSL's E-9 replay entrypoint.
///
/// # Errors
/// Returns FSL's typed replay refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn replay_state_clause_e9(
    request: StateClauseReplayRequest,
    cancel: &Cancel,
) -> Result<ReplayE9Result, ReplayRefusal> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits) = request.into_parts();
    let bounds = caller_bounds(&bounds, cancel);
    fsl_replay::replay_state_clause(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        cancel,
    )
    .map(|result| ReplayE9Result::StateClause(Box::new(result)))
}

/// Runs a Codegen-prepared invariant request through the shared FSL E-9 clause entrypoint.
///
/// Invariant and operation state-clause envelopes share FSL's state-clause replay function;
/// the separate Driver entrypoint makes ownership of the invariant route explicit at call sites.
#[implements("FR-009-AC-31")]
pub fn replay_invariant_e9(
    request: StateClauseReplayRequest,
    cancel: &Cancel,
) -> Result<ReplayE9Result, ReplayRefusal> {
    replay_state_clause_e9(request, cancel)
}
