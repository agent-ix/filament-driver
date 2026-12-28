// SPDX-License-Identifier: AGPL-3.0-or-later
//! The original proof owner and the only native proof publication path.

use std::ffi::OsString;
use std::fs::{File, Permissions};
use std::io::{self, Read};
use std::num::{NonZeroU64, NonZeroUsize};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use filament_exact::{CancelCause, Stop, StorageBudget, StorageClass, StorageLease};
use filament_process_runner::owners::LaunchOwners;
use filament_process_runner::proof::{ProofBudget, ProofCeilings};
use filament_process_runner::root_scope::{
    RootScopeLaunchError, RootWorkerCandidate, RootWorkerConfinement,
};
use filament_process_runner::root_worker::{
    RootWorkerActivation, RootWorkerCommand, RootWorkerPacketLease,
};
use filament_semantic_value::catalog::Category;
use fsl_analyze::analyze::document::EvalContext;
use fsl_command::command::{
    verify_native_prove_terminal, AcknowledgedRecovery, CommandLimits, RecoveryRefusal,
    RecoveryRequest,
};
use fsl_foundation::diagnostic::Code;
use fsl_foundation::stop_record::{StopCause, StopRecord};
use fsl_inspect::RenderSources;
use fsl_replay::{Operation, OutcomeDocument, OutcomeDocumentRead};

use super::super::{
    analyze_text, emit_result_with_replacement, finalize, lifecycle_result_with, streams,
    CommandOutput, CommandResult, OutputFormat, Verb,
};
use crate::proof_worker::proof_run::{
    custody_bytes, recovery_limits, Admission, Bootstrap, EarlyRefusal, Terminal, TerminalFailure,
    ADMISSION_BYTES, BOOTSTRAP_BYTES, ENTRY, HOST_BYTES, TERMINAL_BYTES,
};
use crate::proof_worker::{ChannelError, ChannelLimits, Packet, Supervisor, WorkerAdmission};
use crate::provider_config::ProviderArguments;

const ROOT_LOG_BYTES: NonZeroUsize = NonZeroUsize::new(1024 * 1024).unwrap();
const SUPERVISOR_STACK_BYTES: usize = 2 * 1024 * 1024;

pub(in crate::cli) fn supervise(
    caller: &CommandLimits,
    providers: &ProviderArguments,
    format: OutputFormat,
    raw_arguments: &[OsString],
) -> CommandResult {
    let started = Instant::now();
    let mut ceilings = ProofCeilings::default();
    ceilings.wall_clock = ceilings
        .wall_clock
        .min(Duration::from_millis(caller.deadline_ms()));
    if providers.given() {
        ceilings.wall_clock = ceilings
            .wall_clock
            .min(Duration::from_millis(providers.limits.deadline_ms));
    }
    let provider_memory = providers
        .memory_limit_requested()
        .then_some(providers.limits.max_memory_bytes);
    crate::signals::run_local(|signals| {
        let cancel = crate::signals::execution_cancel(&signals);
        let _session = signals.activate_reporting(cancel.as_ref().clone());
        let budget = ProofBudget::new(started, ceilings, None, provider_memory, cancel.as_ref());
        supervise_budget(&budget, format, raw_arguments)
    })
    .unwrap_or_else(|error| {
        fault(format!(
            "could not initialize proof signal handling: {error}"
        ))
    })
}

fn supervise_budget(
    budget: &ProofBudget,
    format: OutputFormat,
    raw_arguments: &[OsString],
) -> CommandResult {
    let (candidate, received) = match launch(budget, raw_arguments) {
        Ok(result) => result,
        Err(result) => return result,
    };
    let root = candidate.root();
    if !root.cleanup_confirmed() {
        if let Some(stop) = candidate.first_stop() {
            return stopped(stop);
        }
        return unavailable(root.confinement_diagnostic().as_ref());
    }
    if let Some(payload) = received {
        let bounds = budget.scoped_bounds(fsl_replay_base::limits::default_value_limits());
        let exec = fsl_replay_spine::route::route_ctx_with_owner(
            &bounds,
            budget.memory().clone(),
            budget.cancel(),
        );
        return publish(
            &candidate,
            payload.response,
            budget,
            &exec,
            budget.memory(),
            format,
        );
    }
    budget.stopped().map_or_else(
        || unavailable(root.confinement_diagnostic().as_ref()),
        stopped,
    )
}

fn launch<'budget>(
    budget: &'budget ProofBudget,
    raw_arguments: &[OsString],
) -> Result<(RootWorkerCandidate<'budget>, Option<Received>), CommandResult> {
    let setup_failure = |error| {
        budget
            .stopped()
            .map_or_else(|| unavailable(Some(&error)), stopped)
    };
    budget.poll().map_err(stopped)?;
    let run = random_token().map_err(setup_failure)?;
    let _supervisor_stack = budget
        .retain(filament_exact::length_amount(SUPERVISOR_STACK_BYTES))
        .map_err(stopped)?;
    let host_bytes = NonZeroU64::new((budget.memory().bound() / 4).max(1).min(HOST_BYTES.get()))
        .unwrap_or(NonZeroU64::MIN);
    let (handoff, activation) = budget
        .prepare_root_worker(host_bytes)
        .map_err(|_| budget.stopped().map_or_else(|| unavailable(None), stopped))?;
    let directory = std::env::current_dir().map_err(setup_failure)?;
    let current_exe = std::env::current_exe().map_err(setup_failure)?;
    let staging = tempfile::Builder::new()
        .prefix("fsl-proof-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .map_err(setup_failure)?;
    let confinement =
        RootWorkerConfinement::prepare(&directory, &[], staging.path()).map_err(setup_failure)?;
    let mut child = Command::new(current_exe);
    child
        .arg(ENTRY)
        .arg(URL_SAFE_NO_PAD.encode(run))
        .args(raw_arguments);
    let (launched, received) = thread::scope(|scope| {
        let transport = thread::Builder::new()
            .name("fsl-proof-supervisor".to_owned())
            .stack_size(SUPERVISOR_STACK_BYTES)
            .spawn_scoped(scope, || receive(activation, budget, run));
        let transport = match transport {
            Ok(transport) => transport,
            Err(error) => return (Err(RootScopeLaunchError::Launch(error)), None),
        };
        let launched = budget.launch_confined_root_worker_candidate(
            RootWorkerCommand::for_private_stdio_entry(child),
            &confinement,
            ROOT_LOG_BYTES,
            &LaunchOwners::real(),
            handoff,
        );
        (launched, transport.join().ok().flatten())
    });
    if launched.as_ref().map_or(received.is_some(), |candidate| {
        candidate.root().launch().started && !candidate.root().cleanup_confirmed()
    }) {
        // A granted worker may still hold the writable staging directory.
        let _retained_path = staging.keep();
    }
    let launched = launched.map_err(|error| match error {
        RootScopeLaunchError::Stopped(stop) => stopped(stop),
        RootScopeLaunchError::Launch(error) => setup_failure(error),
        RootScopeLaunchError::WorkerAborted => unavailable(None),
    })?;
    Ok((launched, received))
}

struct Received {
    response: Response,
    _backing: RootWorkerPacketLease,
}

enum Response {
    Early(Packet),
    AdmissionProjectionLimit,
    Acknowledged(AcknowledgedRecovery, Option<Packet>),
}

fn receive(
    activation: RootWorkerActivation<'_>,
    budget: &ProofBudget,
    run: [u8; 32],
) -> Option<Received> {
    let abort = activation.abort_handle();
    let peer = activation.wait().ok()?;
    let hard_cap = peer.confirmed_memory_ceiling()?.effective_bytes();
    let (stream, headroom) = peer.into_parts();
    let backing = headroom.reserve(headroom.bound()).ok()?;
    let storage = StorageBudget::new(StorageClass::Workspace, headroom.bound());
    let _controls = storage
        .reserve(filament_exact::length_amount(BOOTSTRAP_BYTES))
        .ok()?;
    let bootstrap = serde_json::to_vec(&Bootstrap {
        deadline_nanos: budget.root_worker_deadline().ok()?.monotonic_nanos(),
        intake_nanos: budget.root_worker_intake().ok()?.monotonic_nanos(),
        confirmed_hard_cap: hard_cap,
    })
    .ok()?;
    let first_stop = || budget.stopped();
    let bounds = budget.scoped_bounds(fsl_replay_base::limits::default_value_limits());
    let exec =
        fsl_replay_spine::route::route_ctx_with_owner(&bounds, storage.clone(), budget.cancel());
    let supervisor = Supervisor::new(
        stream,
        run,
        ChannelLimits {
            deadline: budget.deadline(),
            cancel: budget.cancel(),
            first_stop: &first_stop,
            storage: &storage,
            bootstrap_bytes: BOOTSTRAP_BYTES,
            custody_bytes: custody_bytes(),
            admission_bytes: ADMISSION_BYTES,
            terminal_bytes: TERMINAL_BYTES,
        },
    );
    let recovery = recovery_limits(headroom.bound());
    let mut admission_limited = false;
    let transport = supervisor.receive_owned(
        &bootstrap,
        |request| {
            let _reader = reserve_projection(request.len(), &storage, budget)?;
            if let Some(milliseconds) = RecoveryRequest::request_milliseconds(request).ok()? {
                budget
                    .tighten_from_intake(Duration::from_millis(milliseconds))
                    .ok()?;
            }
            Some(budget.root_worker_deadline().ok()?.monotonic_nanos())
        },
        |request, packet| {
            let admission = Admission::decode(packet.bytes())?;
            let result = RecoveryRequest::from_retained(request.bytes(), run, recovery, &exec)
                .and_then(|request| {
                    request.admit(admission.receipt, admission.commitment, recovery, &exec)
                });
            admission_limited = matches!(&result, Err(RecoveryRefusal::Limit));
            checked_recovery(result, budget)
        },
        random_token,
    );
    let response = match transport {
        Ok(WorkerAdmission::EarlyRefusal(packet)) => Response::Early(packet),
        Ok(WorkerAdmission::Acknowledged(ack)) => {
            let (receipt, terminal) = ack.receive_terminal();
            let receipt = receipt
                .acknowledge(|_| Ok::<_, std::convert::Infallible>(()))
                .ok()?;
            let terminal = match terminal {
                Ok(packet) => match Terminal::decode(packet.bytes()) {
                    Some(Terminal::Failed(TerminalFailure::ChargedProjection(limit))) => {
                        // The transport has checked the exact ACK token and EOF.
                        // Record the original stop while the worker is tearing down.
                        match receipt.projection_stop(limit) {
                            Ok(stop) => {
                                budget.stop(stop);
                            }
                            Err(_) if budget.stopped().is_none() => abort.request(),
                            Err(_) => {}
                        }
                        None
                    }
                    _ => Some(packet),
                },
                Err(error) => {
                    record_channel_stop(error, budget);
                    if budget.stopped().is_none() {
                        abort.request();
                    }
                    None
                }
            };
            Response::Acknowledged(receipt, terminal)
        }
        Err(ChannelError::AdmissionRefused) if admission_limited => {
            abort.request();
            Response::AdmissionProjectionLimit
        }
        Err(error) => {
            record_channel_stop(error, budget);
            if budget.stopped().is_none() {
                abort.request();
            }
            return None;
        }
    };
    Some(Received {
        response,
        _backing: backing,
    })
}

fn publish(
    candidate: &RootWorkerCandidate<'_>,
    response: Response,
    budget: &ProofBudget,
    exec: &EvalContext<'_>,
    storage: &StorageBudget,
    format: OutputFormat,
) -> CommandResult {
    let mut acknowledged = None;
    let mut recovered = None;
    let mut projection = None;
    let primary = match response {
        Response::AdmissionProjectionLimit => Some(projection_limit()),
        Response::Early(packet) => {
            if let Some(stop) = budget.stopped() {
                return stopped(stop);
            }
            if !completed_worker(candidate) {
                return unavailable(candidate.root().confinement_diagnostic().as_ref());
            }
            projection = reserve_projection(packet.bytes().len(), storage, budget);
            projection
                .as_ref()
                .and_then(|_| early_result(packet.bytes(), format))
        }
        Response::Acknowledged(receipt, terminal) => {
            acknowledged = Some(receipt);
            terminal.and_then(|packet| {
                if !completed_worker(candidate) || budget.stopped().is_some() {
                    return None;
                }
                match Terminal::decode(packet.bytes())? {
                    Terminal::Native {
                        commitment,
                        outcome,
                        render,
                    } => {
                        let receipt = acknowledged.as_ref()?;
                        let verification = verify_native_prove_terminal(
                            receipt,
                            outcome,
                            render,
                            commitment,
                            recovery_limits(storage.bound()),
                            exec,
                        );
                        let verified = match verification {
                            Err(RecoveryRefusal::Limit) => return Some(projection_limit()),
                            Err(RecoveryRefusal::ChargedProjection(limit)) => {
                                budget.stop(receipt.projection_stop(limit).ok()?);
                                return None;
                            }
                            Err(
                                RecoveryRefusal::Unavailable
                                | RecoveryRefusal::UnavailableProjection(_),
                            ) => return Some(unsupported_evidence()),
                            other => checked_recovery(other, budget)?,
                        };
                        projection =
                            Some(reserve_projection(packet.bytes().len(), storage, budget)?);
                        render_outcome(verified.outcome(), format, verified.render_sources())
                    }
                    Terminal::Failed(TerminalFailure::UnsupportedEvidence) => {
                        Some(unsupported_evidence())
                    }
                    Terminal::Failed(TerminalFailure::ProjectionLimit) => Some(projection_limit()),
                    // receive settles the charge against its authenticated ACK.
                    Terminal::Failed(TerminalFailure::ChargedProjection(_)) => None,
                    Terminal::Failed(failure @ TerminalFailure::WorkspaceLimit { .. }) => {
                        let cap = candidate
                            .root()
                            .telemetry()
                            .ok()?
                            .ceiling
                            .effective_bytes()
                            .get();
                        record_storage_stop(failure.workspace_stop(cap)?, budget);
                        None
                    }
                }
            })
        }
    };
    let primary = primary
        .unwrap_or_else(|| fault("the private proof worker ended without a verified outcome"));
    let primary = finalize(primary, Verb::Prove, format);
    let category =
        emit_result_with_replacement(&primary, format, streams::write_primary_stdout, || {
            let stop = budget.stopped()?;
            recovered = acknowledged
                .take()
                .and_then(|receipt| receipt.settle(stop.clone(), exec).ok());
            let replacement = recovered
                .as_ref()
                .and_then(|result| {
                    render_outcome(result.outcome(), format, &RenderSources::from_sources([]))
                })
                .unwrap_or_else(|| stopped(stop));
            Some(finalize(replacement, Verb::Prove, format))
        });
    CommandResult {
        diagnostic: None,
        streamed: true,
        ..CommandResult::failure(category, "")
    }
}

fn reserve_projection(
    bytes: usize,
    storage: &StorageBudget,
    budget: &ProofBudget,
) -> Option<StorageLease> {
    // Retain the rendered JSON tree, text and final stream bytes, including
    // their structural allocations, until the publication check.
    let bytes = filament_exact::length_amount(bytes).saturating_mul(64);
    storage
        .reserve(bytes)
        .map_err(|error| record_storage_stop(error, budget))
        .ok()
}

fn checked_recovery<T>(result: Result<T, RecoveryRefusal>, budget: &ProofBudget) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(RecoveryRefusal::Stopped(stop)) => {
            record_storage_stop(stop, budget);
            None
        }
        Err(_) => None,
    }
}

fn record_channel_stop(error: ChannelError<'_>, budget: &ProofBudget) {
    if let ChannelError::Storage(stop) = error {
        record_storage_stop(stop, budget);
    }
}

fn record_storage_stop(stop: Stop, budget: &ProofBudget) {
    if let Ok(record) = StopRecord::from_kernel(stop, "storage.workspace_bytes") {
        budget.stop(record);
    }
}

fn completed_worker(candidate: &RootWorkerCandidate<'_>) -> bool {
    candidate.root().confinement_verified()
        && candidate.root().raw_target_status() == Some(0)
        && !candidate.worker_aborted()
}

fn early_result(bytes: &[u8], format: OutputFormat) -> Option<CommandResult> {
    match EarlyRefusal::decode(bytes)? {
        EarlyRefusal::ProjectionLimit => Some(projection_limit()),
        EarlyRefusal::ProviderConfiguration(reason) => Some(CommandResult {
            output: CommandOutput::ConfigurationPreflight,
            ..CommandResult::failure(Category::Refusal, reason)
        }),
        EarlyRefusal::NativeOutcome(bytes) => {
            let outcome = fsl_replay::outcome::read_outcome_document(bytes).ok()?;
            if outcome.operation() != Operation::Prove
                || !outcome.items().is_empty()
                || !outcome.artifacts().is_empty()
                || outcome.result().is_some()
                || outcome
                    .registry()
                    .is_none_or(|registry| !registry.is_empty())
                || !matches!(
                    category_of(&outcome),
                    Some(
                        Category::Refusal
                            | Category::Unsupported
                            | Category::Incomplete
                            | Category::InternalFailure
                    )
                )
            {
                return None;
            }
            render_outcome(&outcome, format, &RenderSources::from_sources([]))
        }
    }
}

fn projection_limit() -> CommandResult {
    use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;

    CommandResult::document(
        OutcomeDocument::new(Operation::Prove, None, Category::Incomplete)
            .with_empty_lifecycle_members()
            .with_diagnostics(vec![OutcomeDiagnostic::new(
                None,
                Code::ResourceExhausted.as_str(),
                None,
                "proof evidence exceeded a configured projection limit",
            )]),
    )
}

fn render_outcome(
    outcome: &OutcomeDocumentRead,
    format: OutputFormat,
    sources: &RenderSources,
) -> Option<CommandResult> {
    let category = category_of(outcome)?;
    Some(lifecycle_result_with(
        outcome.as_json(),
        category.exit_code(),
        format,
        "prove",
        |value, category| analyze_text(value, category, sources),
    ))
}

fn unsupported_evidence() -> CommandResult {
    CommandResult::failure(
        Category::Unsupported,
        "proof-evidence-unavailable: the admitted evidence cannot be verified at the publication boundary",
    )
}

fn category_of(outcome: &OutcomeDocumentRead) -> Option<Category> {
    Category::ALL
        .into_iter()
        .find(|category| category.as_str() == outcome.category())
}

fn random_token() -> io::Result<[u8; 32]> {
    let mut token = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut token)?;
    Ok(token)
}

fn unavailable(source: Option<&io::Error>) -> CommandResult {
    let explanation = source.map_or_else(
        || "could not confirm a confined proof worker and its teardown".to_owned(),
        ToString::to_string,
    );
    CommandResult::failure(
        Category::Unsupported,
        format!("containment-unavailable: {explanation}"),
    )
}

fn fault(message: impl Into<String>) -> CommandResult {
    CommandResult::failure(Category::InternalFailure, message)
}

fn stopped(stop: &StopRecord) -> CommandResult {
    use fsl_foundation::diagnostic::Stopped;
    let document = match stop.cause {
        StopCause::Cancelled => OutcomeDocument::from_stopped(
            Operation::Prove,
            Stopped::Cancelled(CancelCause::Requested),
        ),
        StopCause::Deadline => OutcomeDocument::from_stopped(
            Operation::Prove,
            Stopped::Cancelled(CancelCause::Deadline),
        ),
        _ => {
            let (code, cause) = fsl_replay_base::shared_wire::diagnostic::stop_catalog(stop);
            let message = if stop.cause == StopCause::StorageLimit {
                "the original proof budget exhausted its workspace allocation"
            } else {
                "the original proof reached a configured resource limit"
            };
            OutcomeDocument::new(Operation::Prove, None, Category::Incomplete).with_diagnostics(
                vec![
                    fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic::new(
                        Some(cause),
                        code.as_str(),
                        None,
                        message,
                    ),
                ],
            )
        }
    };
    CommandResult::document(document.with_empty_lifecycle_members())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[test]
    #[trace("FSpec-FR-833-AC-20", "FSpec-FR-833-AC-27")]
    fn projection_limit_reports_incomplete_without_claiming_a_workspace_stop() {
        let result = early_result(&[3], OutputFormat::Json).unwrap();
        assert_eq!(result.category, Category::Incomplete);
        let document = result.document.unwrap();
        let bytes = fsl_command::outcome_format::outcome_document_bytes(&document).unwrap();
        let outcome = fsl_replay::outcome::read_outcome_document(&bytes).unwrap();
        assert_eq!(outcome.category(), Category::Incomplete.as_str());
        assert_eq!(
            outcome.diagnostics()[0]["code"],
            Code::ResourceExhausted.as_str()
        );
        assert!(outcome.diagnostics()[0]
            .get("detail")
            .is_none_or(serde_json::Value::is_null));

        let mut terminal = vec![2];
        terminal.extend(serde_json::to_vec(&TerminalFailure::ProjectionLimit).unwrap());
        assert!(matches!(
            Terminal::decode(&terminal),
            Some(Terminal::Failed(TerminalFailure::ProjectionLimit))
        ));
    }

    #[test]
    #[trace("FSpec-FR-833-AC-2", "FSpec-FR-833-AC-20")]
    fn early_proof_refusal_cannot_publish_a_proof_or_another_operation() {
        let refusal = fsl_command::command::RunError::new(
            Operation::Prove,
            fsl_command::command::RunCause::AnalyzeRefused(Box::new(
                fsl_analyze::analyze::AnalyzeRefusal::InvocationRequired,
            )),
            fsl_command::Sources::default(),
        );
        let outcome =
            fsl_command::outcome_format::outcome_document_bytes(&refusal.outcome_document())
                .expect("FSL writes a canonical whole-request refusal");
        let mut early = vec![1];
        early.extend(outcome);
        assert!(early_result(&early, OutputFormat::Json).is_some());

        for (operation, category, accepted) in [
            (Operation::Prove, Category::Success, false),
            (Operation::Analyze, Category::Refusal, false),
        ] {
            let document =
                OutcomeDocument::new(operation, None, category).with_empty_lifecycle_members();
            let outcome = fsl_command::outcome_format::outcome_document_bytes(&document).unwrap();
            let mut early = vec![1];
            early.extend(outcome);
            assert_eq!(early_result(&early, OutputFormat::Json).is_some(), accepted);
        }
    }
}
