// SPDX-License-Identifier: AGPL-3.0-or-later
//! Same-executable worker for native proof admission and settlement.

mod supervisor;
pub(super) use supervisor::supervise;

use std::ffi::{OsStr, OsString};
use std::process::ExitCode;
use std::time::Instant;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use filament_exact::{Cancel, StorageBudget, StorageClass};
use filament_process_runner::confined_phase::{
    ConfinedPhaseRunner, ConfinedWorkerChannel, RootWorkerDeadline, RootWorkerIntake,
};
use filament_process_runner::proof::PROOF_WALL_CLOCK;
use fsl_command::command::{NativeProofError, RecoveryRefusal, RunCause};
use fsl_replay::{Operation, OutcomeDocument};

use super::{
    finalize, options, outcome_document_bytes, CommandOutput, CommandResult, OutputFormat,
    RequestOptions, Scan, Verb,
};
use crate::proof_worker::proof_run::{
    custody_bytes, recovery_limits, Bootstrap, EarlyRefusal, Exchange, TerminalFailure,
    ADMISSION_BYTES, BOOTSTRAP_BYTES, ENTRY, TERMINAL_BYTES,
};
use crate::proof_worker::{stdio, BootstrappedWorker, ChannelLimits, Worker};

/// The private entry has no public output path, including on protocol failure.
pub(crate) fn private_proof_entry() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(ENTRY)) {
        return None;
    }
    let outcome = args
        .next()
        .and_then(|run| URL_SAFE_NO_PAD.decode(run.to_str()?).ok())
        .and_then(|run| run.try_into().ok())
        .and_then(|run| worker(run, args.collect()));
    Some(if outcome.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn worker(run: [u8; 32], args: Vec<OsString>) -> Option<()> {
    if std::process::id() != 1 {
        return None;
    }
    let stream = stdio::adopt_stdin().ok()?;
    let trusted = ConfinedWorkerChannel::verify(&stream).ok()?;
    let bootstrap_storage = StorageBudget::new(StorageClass::Workspace, BOOTSTRAP_BYTES as u64);
    let bootstrap_cancel = Cancel::new();
    let worker = Worker::new(
        stream.try_clone().ok()?,
        run,
        ChannelLimits {
            deadline: Instant::now() + PROOF_WALL_CLOCK,
            cancel: &bootstrap_cancel,
            first_stop: &|| None,
            storage: &bootstrap_storage,
            bootstrap_bytes: BOOTSTRAP_BYTES,
            custody_bytes: 0,
            admission_bytes: 0,
            terminal_bytes: 0,
        },
    )
    .receive_bootstrap()
    .ok()?;
    let bootstrap: Bootstrap = serde_json::from_slice(worker.bootstrap()).ok()?;
    let absolute = RootWorkerDeadline::from_monotonic_nanos(bootstrap.deadline_nanos);
    let intake = RootWorkerIntake::from_monotonic_nanos(bootstrap.intake_nanos);
    let signal_cancel = Cancel::new();
    let mut phase_runner = ConfinedPhaseRunner::from_authenticated_bootstrap_with_intake(
        trusted,
        absolute,
        intake,
        &signal_cancel,
        bootstrap.confirmed_hard_cap,
        bootstrap.confirmed_hard_cap,
    )
    .ok()?;
    let cancel = phase_runner.cancel().clone();
    let storage = phase_runner.memory().clone();
    let worker = worker.bind(ChannelLimits {
        deadline: phase_runner.deadline(),
        cancel: &cancel,
        first_stop: &|| None,
        storage: &storage,
        bootstrap_bytes: BOOTSTRAP_BYTES,
        custody_bytes: custody_bytes(),
        admission_bytes: ADMISSION_BYTES,
        terminal_bytes: TERMINAL_BYTES,
    });
    let Scan::Options(scanned) = options::scan(options::entry(Verb::Prove.name())?, &args).ok()?
    else {
        return None;
    };
    let options = RequestOptions::from_scanned(Verb::Prove, &scanned).ok()?;
    crate::signals::run_local(|signals| {
        let _session = signals.activate_reporting(signal_cancel.clone());
        run_opened(
            worker,
            &options,
            &mut phase_runner,
            &signals,
            &cancel,
            &storage,
            run,
        )
    })
    .ok()?
}

fn run_opened(
    mut worker: BootstrappedWorker<'_>,
    options: &RequestOptions,
    phase_runner: &mut ConfinedPhaseRunner<'_>,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
    storage: &StorageBudget,
    run: [u8; 32],
) -> Option<()> {
    let (caller, opened) = match super::commands::open_proof_in_worker(options, cancel, storage) {
        Ok(prepared) => prepared,
        Err(result) => return send_early(Exchange::PreAdmission(worker), *result),
    };
    let deadline = worker.announce_request(opened.request_bytes()).ok()?;
    phase_runner
        .tighten_deadline(RootWorkerDeadline::from_monotonic_nanos(deadline))
        .ok()?;
    let route = phase_runner.scoped_bounds(fsl_replay_base::limits::default_value_limits());
    let exec = fsl_replay_spine::route::route_ctx_with_owner(&route, storage.clone(), cancel);
    let recovery = recovery_limits(storage.bound());
    let mut exchange = Exchange::PreAdmission(worker);
    let mut admission_failure = None;
    let result = super::commands::prove_in_worker(
        opened,
        &caller,
        options,
        signals,
        cancel,
        storage,
        &mut |admission| match exchange.admit(admission, run, recovery, &exec) {
            Ok(commitment) => commitment,
            Err(error) => {
                admission_failure = Some(error);
                None
            }
        },
        recovery,
        &exec,
    );
    if let Some(failure) = admission_failure {
        return send_projection_failure(exchange, failure);
    }
    match result {
        Ok(Ok(proof)) => exchange.send_terminal(&proof).ok(),
        Ok(Err(NativeProofError::Run(error))) => match &error.cause {
            RunCause::NativeStop(stop) => {
                send_projection_failure(exchange, RecoveryRefusal::Stopped(stop.clone()))
            }
            _ => send_early(exchange, CommandResult::document(error.outcome_document())),
        },
        Ok(Err(NativeProofError::Recovery(error))) => send_projection_failure(exchange, error),
        Err(error) => send_early(exchange, *error),
    }
}

fn send_projection_failure(exchange: Exchange<'_>, failure: RecoveryRefusal) -> Option<()> {
    let before_admission = matches!(&exchange, Exchange::PreAdmission(_));
    match failure {
        RecoveryRefusal::Stopped(stop) if before_admission => {
            let document = OutcomeDocument::from_stopped(
                Operation::Prove,
                fsl_foundation::diagnostic::Stopped::Kernel(stop),
            );
            send_early(exchange, CommandResult::document(document))
        }
        RecoveryRefusal::Stopped(stop) => exchange.send_failure(TerminalFailure::from_workspace_stop(stop)?).ok(),
        RecoveryRefusal::Limit | RecoveryRefusal::ChargedProjection(_) if before_admission => {
            exchange.send_early(EarlyRefusal::ProjectionLimit).ok()
        }
        RecoveryRefusal::Limit => exchange.send_failure(TerminalFailure::ProjectionLimit).ok(),
        RecoveryRefusal::ChargedProjection(limit) => {
            exchange.send_failure(TerminalFailure::ChargedProjection(limit)).ok()
        }
        RecoveryRefusal::Unavailable | RecoveryRefusal::UnavailableProjection(_) if before_admission => {
            send_early(exchange, CommandResult::failure(
                super::Category::Unsupported,
                "proof-evidence-unavailable: the worker could not project its admitted evidence",
            ))
        }
        RecoveryRefusal::Unavailable | RecoveryRefusal::UnavailableProjection(_) => {
            exchange.send_failure(TerminalFailure::UnsupportedEvidence).ok()
        }
        _ => None,
    }
}

fn send_early(exchange: Exchange<'_>, result: CommandResult) -> Option<()> {
    if result.output == CommandOutput::ConfigurationPreflight {
        return exchange
            .send_early(EarlyRefusal::ProviderConfiguration(
                result.diagnostic.as_deref()?,
            ))
            .ok();
    }
    let result = finalize(result, Verb::Prove, OutputFormat::Json);
    let document = result.document?.with_empty_lifecycle_members();
    let bytes = outcome_document_bytes(&document).ok()?;
    exchange
        .send_early(EarlyRefusal::NativeOutcome(&bytes))
        .ok()
}
