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
    ConfinedPhaseRunner, ConfinedWorkerChannel, RootWorkerDeadline,
};
use filament_process_runner::proof::PROOF_WALL_CLOCK;

use super::{
    finalize, options, outcome_document_bytes, CommandOutput, CommandResult, OutputFormat,
    RequestOptions, Scan, Verb,
};
use crate::proof_worker::proof_run::{
    recovery_limits, Bootstrap, EarlyRefusal, Exchange, ADMISSION_BYTES, BOOTSTRAP_BYTES, ENTRY,
    OUTCOME_BYTES, TERMINAL_BYTES,
};
use crate::proof_worker::{stdio, ChannelLimits, Worker};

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
            admission_bytes: 0,
            terminal_bytes: 0,
        },
    )
    .receive_bootstrap()
    .ok()?;
    let bootstrap: Bootstrap = serde_json::from_slice(worker.bootstrap()).ok()?;
    let absolute = RootWorkerDeadline::from_monotonic_nanos(bootstrap.deadline_nanos);
    let signal_cancel = Cancel::new();
    let phase_runner = ConfinedPhaseRunner::from_authenticated_bootstrap(
        trusted,
        absolute,
        &signal_cancel,
        bootstrap.memory_bytes,
    )
    .ok()?;
    let cancel = phase_runner.cancel();
    let recovery = recovery_limits(bootstrap.memory_bytes.get());
    let storage = phase_runner.memory();
    let worker = worker.bind(ChannelLimits {
        deadline: phase_runner.deadline(),
        cancel,
        first_stop: &|| None,
        storage,
        bootstrap_bytes: BOOTSTRAP_BYTES,
        admission_bytes: ADMISSION_BYTES,
        terminal_bytes: TERMINAL_BYTES,
    });
    let Scan::Options(scanned) = options::scan(options::entry(Verb::Prove.name())?, &args).ok()?
    else {
        return None;
    };
    let options = RequestOptions::from_scanned(Verb::Prove, &scanned).ok()?;
    let route = fsl_replay_spine::route::route_bounds(
        fsl_replay_base::limits::default_value_limits(),
        cancel,
    );
    let exec = fsl_replay_spine::route::route_ctx_with_owner(&route, storage.clone(), cancel);
    let mut exchange = Exchange::PreAdmission(worker);
    let result = crate::signals::run_local(|signals| {
        let _session = signals.activate_reporting(signal_cancel.clone());
        super::commands::prove_in_worker(&options, &signals, cancel, &mut |admission| {
            exchange.admit(admission, run, recovery, &exec)
        })
    })
    .ok()?;
    match result {
        Ok(Ok(proof)) => {
            let _rendering = storage.reserve(OUTCOME_BYTES.saturating_mul(2)).ok()?;
            let bytes = fsl_foundation::canonical_json::encode_value_with_limit(
                &proof.outcome.as_json(),
                OUTCOME_BYTES,
            )
            .ok()?;
            exchange.send_terminal(&bytes).ok()
        }
        Ok(Err(error)) => send_early(exchange, CommandResult::document(error.outcome_document())),
        Err(error) => send_early(exchange, *error),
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
