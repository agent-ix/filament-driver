// SPDX-License-Identifier: AGPL-3.0-or-later
//! Consuming boundaries for an admitted linked Rust proof.

use filament_contract_codegen as cg;
use filament_exact::{Bounds, StopRecord};
use fsl_analyze::provider::ProviderRequest;
use fsl_command::command::GenerateClaimContext;
use fsl_foundation::{BackendId, RequestIndex};
use fsl_package_read::export::{
    AdmittedProofScope, ContractProof, EmittedMemberScope, PreparedProof, ProofSelectionRefusal,
};
use fsl_replay_base::proof_result::TerminalValue;
use fsl_replay_settle::{LinkedInvocation, TerminalRecord, settle_linked_proof};
use ix_trace_rs::implements;

use cg::core::artifact::Artifact;
use cg::function_runner::{ConcreteObservation, NamedInput};

/// The only execution evidence accepted by the linked state transitions.
pub(crate) enum Event<'a> {
    Generated(&'a [Artifact]),
    Kani(cg::KaniLinkedRun),
    Verus(cg::verus_run::VerusLinkedRun),
    Observed(&'a ConcreteObservation),
    Stopped(&'a StopRecord),
}

/// The original evidence owed to the FSL result owner.
pub(crate) enum ReplayNeed<'a> {
    Inputs(&'a [NamedInput]),
    Contract {
        proof: &'a ContractProof<'a>,
        inputs: &'a [NamedInput],
    },
    Invoke {
        source: &'a cg::UserSourceSnapshot,
        function: &'a cg::ResolvedProofFunction,
        inputs: &'a [NamedInput],
    },
}

pub(crate) struct Requested<'a> {
    index: RequestIndex,
    original: OriginalRequest<'a>,
}

#[derive(Clone, Copy)]
enum OriginalRequest<'a> {
    Provider(&'a ProviderRequest<'a>),
    Generate(&'a GenerateClaimContext<'a>),
}

pub(crate) struct Admitted<'a>(OriginalRequest<'a>);
pub(crate) struct Selected<'a>(&'a PreparedProof<'a>);
pub(crate) struct Prepared<'a>(Vec<cg::PreparedShapes<'a, 'a>>);
pub(crate) struct Emitted<'a> {
    artifacts: &'a [Artifact],
    members: Vec<cg::PreparedShapes<'a, 'a>>,
    scope: AdmittedProofScope<'a>,
}
pub(crate) struct Running<'a>(Emitted<'a>);
pub(crate) struct Classified<'a> {
    members: Vec<cg::PreparedShapes<'a, 'a>>,
    invocation: LinkedInvocation<'a>,
    event: Event<'a>,
}
pub(crate) struct Confirming<'a> {
    classified: Classified<'a>,
    member: usize,
    inputs: &'a [NamedInput],
}
pub(crate) struct Stopping<'a>(&'a StopRecord);
pub(crate) struct Settled(TerminalRecord);

/// What the original classified member authorizes the candidate finder to read.
pub(crate) enum CandidateSource<'a> {
    /// Decode a candidate from this member's actual Kani falsification report.
    KaniPlayback(&'a cg::KaniExecutionEvidence),
    /// Search the original prepared member for a candidate independent of Verus's proof status.
    IndependentSearch,
}

/// A candidate advances the same confirmation transition for either verifier.
pub(crate) enum Confirmation<'a> {
    Candidate(Live<'a, Confirming<'a>>),
    NoCandidate(Live<'a, Classified<'a>>),
}

/// An original request item and its reusable budget, borrowed for each transition.
pub(crate) struct Live<'a, Phase> {
    index: RequestIndex,
    backend: &'a BackendId,
    budget: &'a cg::ProofBudget,
    bounds: &'a Bounds,
    source: Option<&'a cg::UserSourceSnapshot>,
    phase: Phase,
}

pub(crate) enum TransitionRefusal<'a> {
    Selection(ProofSelectionRefusal),
    Member,
    Evidence,
    Stop(Live<'a, Stopping<'a>>),
}

impl<'a> Requested<'a> {
    pub(crate) const fn for_provider(
        index: RequestIndex,
        request: &'a ProviderRequest<'a>,
    ) -> Self {
        Self {
            index,
            original: OriginalRequest::Provider(request),
        }
    }

    pub(crate) fn for_generate(claim: &'a GenerateClaimContext<'a>) -> Option<Self> {
        Some(Self {
            index: claim.request_index()?,
            original: OriginalRequest::Generate(claim),
        })
    }

    pub(crate) fn admit(
        self,
        backend: &'a BackendId,
        budget: &'a cg::ProofBudget,
        bounds: &'a Bounds,
        source: Option<&'a cg::UserSourceSnapshot>,
    ) -> Result<Live<'a, Admitted<'a>>, TransitionRefusal<'a>> {
        let live = Live {
            index: self.index,
            backend,
            budget,
            bounds,
            source,
            phase: Admitted(self.original),
        }
        .active()?;
        let backend_matches = match live.phase.0 {
            OriginalRequest::Provider(request) => request.backend() == backend,
            OriginalRequest::Generate(_) => true,
        };
        if !backend_matches || budget.scoped_bounds(*bounds.limits()) != *bounds {
            return live.refuse(TransitionRefusal::Member);
        }
        Ok(live)
    }
}

impl<'a, Phase> Live<'a, Phase> {
    fn active(self) -> Result<Self, TransitionRefusal<'a>> {
        match self.budget.poll() {
            Ok(()) => Ok(self),
            Err(stop) => Err(TransitionRefusal::Stop(self.with_phase(Stopping(stop)))),
        }
    }

    fn with_phase<Next>(self, phase: Next) -> Live<'a, Next> {
        Live {
            index: self.index,
            backend: self.backend,
            budget: self.budget,
            bounds: self.bounds,
            source: self.source,
            phase,
        }
    }

    pub(crate) fn stop(self, stop: StopRecord) -> Live<'a, Stopping<'a>> {
        let stop = self.budget.stop(stop);
        self.with_phase(Stopping(stop))
    }

    fn retain(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        Settled::retain(self.index, self.backend, record)
    }

    fn refuse<T>(self, refusal: TransitionRefusal<'a>) -> Result<T, TransitionRefusal<'a>> {
        self.active()?;
        Err(refusal)
    }
}

impl<'a> Live<'a, Admitted<'a>> {
    pub(crate) fn select(
        self,
        selection: &'a PreparedProof<'a>,
    ) -> Result<Live<'a, Selected<'a>>, TransitionRefusal<'a>> {
        let active = self.active()?;
        let matches = match active.phase.0 {
            OriginalRequest::Provider(request) => {
                request.owns_prepared_proof(active.index, selection)
            }
            OriginalRequest::Generate(claim) => claim.owns_prepared_proof(selection),
        };
        if !matches {
            return active.refuse(TransitionRefusal::Member);
        }
        Ok(active.with_phase(Selected(selection)))
    }
}

impl<'a> Live<'a, Selected<'a>> {
    pub(crate) fn prepare(
        self,
        members: Vec<cg::PreparedShapes<'a, 'a>>,
    ) -> Result<Live<'a, Prepared<'a>>, TransitionRefusal<'a>> {
        let selected = self.active()?;
        let job = selected.phase.0.job();
        if members.is_empty() || members.len() != job.member_count() {
            return selected.refuse(TransitionRefusal::Member);
        }
        for (position, member) in members.iter().enumerate() {
            if position != member.member().position()
                || !std::ptr::eq(job.obligation(), member.member().job().obligation())
                || !member.belongs_to(selected.bounds, selected.budget.memory(), selected.source)
            {
                return selected.refuse(TransitionRefusal::Member);
            }
        }
        Ok(selected.active()?.with_phase(Prepared(members)))
    }
}

impl<'a> Live<'a, Prepared<'a>> {
    pub(crate) fn members(&self) -> &[cg::PreparedShapes<'a, 'a>] {
        &self.phase.0
    }

    pub(crate) fn admit_emission(
        self,
        artifacts: &'a [Artifact],
        scope: &[EmittedMemberScope<'a>],
    ) -> Result<Live<'a, Emitted<'a>>, TransitionRefusal<'a>> {
        let active = self.active()?;
        if scope.iter().any(|member| {
            let mut primary = artifacts
                .iter()
                .filter(|artifact| artifact.path == member.artifact);
            !primary
                .next()
                .is_some_and(|artifact| artifact.contents == member.artifact_source)
                || primary.next().is_some()
                || member.contracts.iter().any(|contract| {
                    let mut matches = artifacts
                        .iter()
                        .filter(|artifact| artifact.path == contract.path);
                    !matches
                        .next()
                        .is_some_and(|artifact| artifact.contents.as_bytes() == contract.bytes)
                        || matches.next().is_some()
                })
        }) {
            return active.refuse(TransitionRefusal::Evidence);
        }
        let scope = match active.phase.0[0].member().job().admit_emitted_scope(
            active.index,
            active.backend,
            scope,
            active.bounds,
            active.budget.memory(),
        ) {
            Ok(scope) => scope,
            Err(ProofSelectionRefusal::Stopped(stop)) => {
                let record = match StopRecord::from_kernel(stop, "storage.workspace_bytes") {
                    Ok(record) => record,
                    Err(failure) => {
                        return active.refuse(TransitionRefusal::Selection(
                            ProofSelectionRefusal::Stopped(failure.0),
                        ));
                    }
                };
                return Err(TransitionRefusal::Stop(active.stop(record)));
            }
            Err(refusal) => return active.refuse(TransitionRefusal::Selection(refusal)),
        };
        let Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: Prepared(members),
        } = active;
        Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: Emitted {
                artifacts,
                members,
                scope,
            },
        }
        .active()
    }
}

impl<'a> Live<'a, Emitted<'a>> {
    pub(crate) fn publish(self) -> Result<Event<'a>, TransitionRefusal<'a>> {
        let active = self.active()?;
        Ok(Event::Generated(active.phase.artifacts))
    }

    pub(crate) fn launch(self) -> Result<Live<'a, Running<'a>>, TransitionRefusal<'a>> {
        let active = self.active()?;
        let Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase,
        } = active;
        Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: Running(phase),
        }
        .active()
    }
}

impl<'a> Live<'a, Running<'a>> {
    pub(crate) fn execute(
        self,
        execute: impl FnOnce(
            &mut LinkedInvocation<'a>,
            &[Artifact],
            &[cg::PreparedShapes<'a, 'a>],
            &'a cg::ProofBudget,
        ) -> Result<Event<'a>, TransitionRefusal<'a>>,
    ) -> Result<Live<'a, Classified<'a>>, TransitionRefusal<'a>> {
        let Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase:
                Running(Emitted {
                    artifacts,
                    members,
                    scope,
                }),
        } = self.active()?;
        let active = Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: (),
        };
        let mut invocation = match LinkedInvocation::start(scope, bounds, budget.memory()) {
            Ok(invocation) => invocation,
            Err(stop) => {
                let record = match StopRecord::from_kernel(stop, "storage.workspace_bytes") {
                    Ok(record) => record,
                    Err(failure) => {
                        return active.refuse(TransitionRefusal::Selection(
                            ProofSelectionRefusal::Stopped(failure.0),
                        ));
                    }
                };
                return Err(TransitionRefusal::Stop(active.stop(record)));
            }
        };
        let result = execute(&mut invocation, artifacts, &members, budget);
        let active = active.active()?;
        let event = result?;
        match &event {
            Event::Kani(_) if backend.as_str() == "kani" => {}
            Event::Verus(_) if backend.as_str() == "verus" => {}
            Event::Generated(_)
            | Event::Kani(_)
            | Event::Verus(_)
            | Event::Observed(_)
            | Event::Stopped(_) => return active.refuse(TransitionRefusal::Evidence),
        }
        active
            .with_phase(Classified {
                members,
                invocation,
                event,
            })
            .active()
    }
}

impl<'a> Live<'a, Classified<'a>> {
    /// Obtain the original member's playback or an independently found candidate.
    /// An empty search returns the classified item for inconclusive settlement.
    /// The finder supplies inputs under the same proof account used for the final recheck.
    #[implements("FSpec-FR-350-AC-5")]
    pub(crate) fn confirm(
        self,
        member: usize,
        find: impl FnOnce(
            CandidateSource<'_>,
            &cg::PreparedShapes<'a, 'a>,
            &'a cg::ProofBudget,
        ) -> Result<Option<&'a [NamedInput]>, TransitionRefusal<'a>>,
    ) -> Result<Confirmation<'a>, TransitionRefusal<'a>> {
        let active = self.active()?;
        let Some(original) = active.phase.members.get(member) else {
            return active.refuse(TransitionRefusal::Member);
        };
        let Some(evidence) =
            candidate_source(&active.phase.event, &active.phase.invocation, member)
        else {
            return active.refuse(TransitionRefusal::Evidence);
        };
        let candidate = find(evidence, original, active.budget);
        let active = active.active()?;
        let Some(inputs) = candidate? else {
            return Ok(Confirmation::NoCandidate(active));
        };
        let Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase,
        } = active;
        Ok(Confirmation::Candidate(Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: Confirming {
                classified: phase,
                member,
                inputs,
            },
        }))
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        if matches!(
            record.value(),
            TerminalValue::Proved { .. } | TerminalValue::Refuted
        ) {
            return self.refuse(TransitionRefusal::Evidence);
        }
        self.active()?.retain(record)
    }

    pub(crate) fn prove(self) -> Result<Settled, TransitionRefusal<'a>> {
        let active = self.active()?;
        let Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase,
        } = active;
        let active = Live {
            index,
            backend,
            budget,
            bounds,
            source,
            phase: (),
        };
        let proofs = match phase.event {
            Event::Kani(run) => run.into_proofs(),
            Event::Verus(run) => run.into_proof().into_iter().collect(),
            Event::Generated(_) | Event::Observed(_) | Event::Stopped(_) => {
                return active.refuse(TransitionRefusal::Evidence);
            }
        };
        let record = settle_linked_proof(phase.invocation, proofs);
        let active = active.active()?;
        active.retain(record.map_err(|_| TransitionRefusal::Evidence)?)
    }
}

fn candidate_source<'a>(
    event: &'a Event<'_>,
    invocation: &LinkedInvocation<'_>,
    member: usize,
) -> Option<CandidateSource<'a>> {
    match event {
        Event::Kani(run) => {
            let report = run.observed_member(invocation, member)?;
            matches!(report.outcome, cg::KaniRunOutcome::Falsified { .. })
                .then_some(CandidateSource::KaniPlayback(report))
        }
        Event::Verus(run) if member == 0 => {
            let report = run.observed_member(invocation)?;
            verus_candidate_source(report)
        }
        Event::Verus(_) | Event::Generated(_) | Event::Observed(_) | Event::Stopped(_) => None,
    }
}

fn verus_candidate_source(report: &cg::verus_run::VerusRunResult) -> Option<CandidateSource<'_>> {
    (report.record.is_some()
        && matches!(
            report.outcome,
            cg::verus_run::VerusRunOutcome::ObligationFailed { .. }
        ))
    .then_some(CandidateSource::IndependentSearch)
}

impl<'a> Live<'a, Confirming<'a>> {
    pub(crate) fn owed_evidence(
        &self,
    ) -> (
        &Event<'a>,
        ReplayNeed<'_>,
        &cg::PreparedShapes<'a, 'a>,
        &AdmittedProofScope<'a>,
    ) {
        let original = &self.phase.classified.members[self.phase.member];
        let need = match original.member().invocation() {
            cg::Invocation::InputsOnly => ReplayNeed::Inputs(self.phase.inputs),
            cg::Invocation::Contract(proof) => ReplayNeed::Contract {
                proof,
                inputs: self.phase.inputs,
            },
            cg::Invocation::Call {
                source, resolved, ..
            } => ReplayNeed::Invoke {
                source,
                function: resolved.as_ref(),
                inputs: self.phase.inputs,
            },
        };
        (
            &self.phase.classified.event,
            need,
            original,
            self.phase.classified.invocation.scope(),
        )
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        if matches!(record.value(), TerminalValue::Proved { .. }) {
            return Err(TransitionRefusal::Evidence);
        }
        self.active()?.retain(record)
    }
}

impl<'a> Live<'a, Stopping<'a>> {
    pub(crate) fn stopped(&self) -> Event<'a> {
        Event::Stopped(self.phase.0)
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        use fsl_replay_base::result::terminal_data::IncompleteCause;

        match record.value() {
            TerminalValue::Incomplete(IncompleteCause::Stopped { stop })
                if stop.as_ref() == self.phase.0 => {}
            TerminalValue::Incomplete(IncompleteCause::TimedOut) if self.budget.timed_out() => {}
            _ => return Err(TransitionRefusal::Evidence),
        }
        self.retain(record)
    }
}

impl Settled {
    fn retain<'a>(
        index: RequestIndex,
        backend: &BackendId,
        record: TerminalRecord,
    ) -> Result<Self, TransitionRefusal<'a>> {
        if record.request_index() != index || record.backend() != Some(backend) {
            return Err(TransitionRefusal::Evidence);
        }
        Ok(Self(record))
    }

    pub(crate) fn into_record(self) -> TerminalRecord {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{CandidateSource, verus_candidate_source};
    use crate::proof_contract::cg::verus_run::{VerusRunOutcome, VerusRunRecord, VerusRunResult};
    use ix_trace_rs::trace;

    #[test]
    #[trace("FSpec-FR-350-AC-5")]
    fn verus_undischarged_member_authorizes_only_independent_candidate_search() {
        let run = VerusRunResult {
            record: Some(VerusRunRecord {
                version: "registered".to_owned(),
                rust_toolchain: "registered".to_owned(),
                executable: "verus".into(),
                arguments: Vec::new(),
                selected_function: "account::deposit".to_owned(),
                original_source_path: "src/lib.rs".into(),
                original_source_sha256: [0; 32],
                generated_source_sha256: [1; 32],
            }),
            outcome: VerusRunOutcome::ObligationFailed {
                obligation: "ensures".to_owned(),
            },
        };
        assert!(matches!(
            verus_candidate_source(&run),
            Some(CandidateSource::IndependentSearch)
        ));
        for outcome in [
            VerusRunOutcome::Proved,
            VerusRunOutcome::TimedOut,
            VerusRunOutcome::MissingTool,
        ] {
            assert!(
                verus_candidate_source(&VerusRunResult {
                    outcome,
                    ..run.clone()
                })
                .is_none()
            );
        }
        assert!(
            verus_candidate_source(&VerusRunResult {
                record: None,
                ..run
            })
            .is_none()
        );
    }
}
