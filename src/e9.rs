// SPDX-License-Identifier: AGPL-3.0-or-later
//! Driver-owned execution of Codegen-prepared E-9 replay requests.

use filament_contract_codegen::replay::CallerLimits;
use filament_contract_codegen::replay::e9::{
    FrameReplayRequest, FunctionReplayRequest, ReplayE9Result, StateClauseReplayRequest,
};
use filament_contract_codegen::replay::function::{ReplayPackage, SpineReplayError};
use filament_contract_codegen::replay::retained_frame::{
    RetainedFrameReplayError, RetainedFrameReplayRequest, prepare_retained_frame,
};
use filament_contract_codegen::replay::state_clause::{
    StateClauseReplayError, StateClauseReplayPreparation,
};
use filament_contract_codegen::{
    KaniObligationHarness, KaniRunOutcome, PlaybackRefusal, WitnessDecodeLimits,
};
use filament_exact::Cancel;
use fsl_foundation::budget::OutputAdmission;
use fsl_replay::{FrameReplayResult, ReplayRefusal, ReplayRequestWire};
use fsl_replay_base::witness::{FrameCounterexample, WitnessPacket};
use ix_trace_rs::implements;

/// Why a retained falsification could not be admitted for function replay.
#[derive(Debug)]
pub enum FunctionReplayIntakeError {
    /// The retained backend outcome did not contain a falsification.
    NotFalsified,
    /// The result belongs to a different generated harness than the supplied checked harness.
    HarnessPathMismatch {
        /// The selected generated harness artifact path.
        expected: String,
        /// The path recorded with this execution result.
        actual: String,
    },
    /// The bounded playback reader refused the retained transcript.
    Playback(PlaybackRefusal),
    /// Codegen refused to bind the typed playback to the selected package and harness.
    Preparation(SpineReplayError),
    /// FSL refused the prepared replay request.
    Replay(Box<ReplayRefusal>),
}

/// Parses one retained Kani falsification under caller and run bounds, binds it to the exact
/// generated harness and selected package, then dispatches the resulting request to FSL.
///
/// The caller supplies the harness path recorded with the execution evidence. The typed
/// `KaniObligationHarness` and `ReplayPackage` are retained from the same checked operation; Codegen
/// rechecks their identity and its own decode limits before constructing the replay request.
#[implements("FR-009-AC-31")]
pub fn replay_falsified_function_e9(
    outcome: &KaniRunOutcome,
    recorded_harness_path: &str,
    harness: &KaniObligationHarness,
    package: &ReplayPackage,
    requested_decode_limits: WitnessDecodeLimits,
    run_decode_limits: WitnessDecodeLimits,
    output_owner: &mut OutputAdmission,
) -> Result<ReplayE9Result, FunctionReplayIntakeError> {
    let KaniRunOutcome::Falsified { counterexample } = outcome else {
        return Err(FunctionReplayIntakeError::NotFalsified);
    };
    if recorded_harness_path != harness.rust.path {
        return Err(FunctionReplayIntakeError::HarnessPathMismatch {
            expected: harness.rust.path.clone(),
            actual: recorded_harness_path.to_owned(),
        });
    }
    let playback = filament_contract_codegen::parse_assertion_playback(
        counterexample,
        harness.identity.harness_symbol.as_str(),
        harness.identity.module_symbol.as_str(),
        requested_decode_limits.bytes.min(run_decode_limits.bytes),
        requested_decode_limits.values.min(run_decode_limits.values),
    )
    .map_err(FunctionReplayIntakeError::Playback)?;
    let request = package
        .prepare_counterexample(harness, &playback)
        .map_err(FunctionReplayIntakeError::Preparation)?;
    replay_function_e9(request, output_owner).map_err(FunctionReplayIntakeError::Replay)
}

/// Runs a Codegen-prepared function request through FSL's E-9 replay entrypoint.
///
/// The output budget belongs to the caller. The request owns the one cancellation handle, the one
/// its `Bounds` carry.
///
/// # Errors
/// Returns FSL's typed replay refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn replay_function_e9(
    request: FunctionReplayRequest,
    output_owner: &mut OutputAdmission,
) -> Result<ReplayE9Result, Box<ReplayRefusal>> {
    let (wire, model_packages, bounds, storage, replay_limits, _envelope) = request.into_parts();
    let decoded = fsl_replay::decode_replay_request(wire, replay_limits);
    let mut context =
        fsl_replay_spine::route::route_ctx_with_owner(&bounds, (*storage).clone(), bounds.cancel());
    context
        .poll()
        .map_err(|stop| Box::new(ReplayRefusal::Stopped(stop)))?;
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
pub fn replay_frame_e9(request: FrameReplayRequest) -> Result<ReplayE9Result, Box<ReplayRefusal>> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits, _unranged) =
        request.into_parts();
    fsl_replay::replay_frame(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        bounds.cancel(),
    )
    .map(|result| ReplayE9Result::Frame(Box::new(result)))
    .map_err(Box::new)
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
) -> Result<ReplayE9Result, Box<ReplayRefusal>> {
    let (wire, model_packages, envelope, replay_limits, bounds, storage) = request.into_parts();
    fsl_replay::replay_frame(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        bounds.cancel(),
    )
    .map(|result: FrameReplayResult| ReplayE9Result::Frame(Box::new(result)))
    .map_err(Box::new)
}

/// Runs FSL's state-clause witness derivation and returns Codegen's validated E-9 request.
///
/// This uses the request wire, normalized packages, envelope, and replay limits supplied by the
/// caller's prepared Codegen context. The derivation runs under the request's cancellation handle;
/// FSL's derivation entrypoint accepts no output-admission handle.
///
/// # Errors
/// Returns Codegen's typed state-clause refusal unchanged.
#[implements("FR-009-AC-31")]
pub fn derive_state_clause_e9_request(
    preparation: StateClauseReplayPreparation,
) -> Result<StateClauseReplayRequest, StateClauseReplayError> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits) =
        preparation.derivation_parts();
    let derived = fsl_replay::derive_state_clause_witness(
        wire,
        model_packages,
        envelope,
        replay_limits,
        &bounds,
        &storage,
        bounds.cancel(),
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
) -> Result<ReplayE9Result, Box<ReplayRefusal>> {
    let (wire, model_packages, envelope, bounds, storage, replay_limits) = request.into_parts();
    fsl_replay::replay_state_clause(
        wire,
        &model_packages,
        &envelope,
        replay_limits,
        &bounds,
        &storage,
        bounds.cancel(),
    )
    .map(|result| ReplayE9Result::StateClause(Box::new(result)))
    .map_err(Box::new)
}

/// Runs a Codegen-prepared invariant request through the shared FSL E-9 clause entrypoint.
///
/// Invariant and operation state-clause envelopes share FSL's state-clause replay function;
/// the separate Driver entrypoint makes ownership of the invariant route explicit at call sites.
#[implements("FR-009-AC-31")]
pub fn replay_invariant_e9(
    request: StateClauseReplayRequest,
) -> Result<ReplayE9Result, Box<ReplayRefusal>> {
    replay_state_clause_e9(request)
}
