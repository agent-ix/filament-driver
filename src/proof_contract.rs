// SPDX-License-Identifier: AGPL-3.0-or-later
//! Consuming boundaries for an admitted linked Rust proof.

use filament_contract_codegen as cg;
use filament_exact::{StopRecord, ValueLimits};
use fsl_foundation::{BackendId, RequestIndex};
use fsl_package::{AdmittedProofScope, EmittedMemberScope, PreparedProof, ProofSelectionRefusal};
use fsl_replay_base::proof_result::TerminalValue;
use fsl_replay_settle::{
    settle_linked_proof, LinkedInvocation, LinkedMemberReport, TerminalRecord,
};

use cg::core::artifact::Artifact;
use cg::function_runner::{ConcreteObservation, NamedInput};

/// The only execution evidence accepted by the linked state transitions.
#[derive(Clone, Copy)]
pub(crate) enum Event<'a> {
    Generated(&'a [Artifact]),
    Kani(&'a [MemberReport<'a, cg::KaniExecutionEvidence>]),
    Verus(&'a [MemberReport<'a, cg::verus_run::VerusRunResult>]),
    Observed(&'a ConcreteObservation),
    Stopped(&'a StopRecord),
}

pub(crate) struct MemberReport<'a, Report> {
    pub position: usize,
    pub report: &'a Report,
}

/// The original evidence owed to the FSL result owner.
pub(crate) enum ReplayNeed<'a> {
    Inputs(&'a [NamedInput]),
    Contract {
        proof: &'a fsl_package::ContractProof<'a>,
        inputs: &'a [NamedInput],
    },
    Invoke {
        source: &'a cg::UserSourceSnapshot,
        function: &'a cg::ResolvedProofFunction,
        inputs: &'a [NamedInput],
    },
}

pub(crate) struct Requested {
    index: RequestIndex,
}

pub(crate) struct Admitted;
pub(crate) struct Selected<'a>(&'a PreparedProof<'a>);
pub(crate) struct Prepared<'a>(Vec<cg::PreparedMember<'a>>);
pub(crate) struct Emitted<'a> {
    artifacts: &'a [Artifact],
    members: Vec<cg::PreparedMember<'a>>,
    scope: AdmittedProofScope<'a>,
}
pub(crate) struct Running<'a>(Emitted<'a>);
pub(crate) struct Classified<'a> {
    members: Vec<cg::PreparedMember<'a>>,
    invocation: LinkedInvocation<'a>,
    proofs: Vec<LinkedMemberReport>,
    event: Event<'a>,
}
pub(crate) struct Confirming<'a> {
    classified: Classified<'a>,
    member: usize,
    inputs: &'a [NamedInput],
}
pub(crate) struct Stopping<'a>(&'a StopRecord);
pub(crate) struct Settled(TerminalRecord);

/// An original request item and its reusable budget, borrowed for each transition.
pub(crate) struct Live<'a, Phase> {
    index: RequestIndex,
    backend: &'a BackendId,
    budget: &'a cg::ProofBudget,
    phase: Phase,
}

pub(crate) enum TransitionRefusal<'a> {
    Selection(ProofSelectionRefusal),
    Member,
    Evidence,
    Stop(Live<'a, Stopping<'a>>),
}

impl Requested {
    pub(crate) const fn new(index: RequestIndex) -> Self {
        Self { index }
    }

    pub(crate) fn admit<'a>(
        self,
        backend: &'a BackendId,
        budget: &'a cg::ProofBudget,
    ) -> Result<Live<'a, Admitted>, TransitionRefusal<'a>> {
        Live {
            index: self.index,
            backend,
            budget,
            phase: Admitted,
        }
        .active()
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
}

impl<'a> Live<'a, Admitted> {
    pub(crate) fn select(
        self,
        selection: &'a PreparedProof<'a>,
    ) -> Result<Live<'a, Selected<'a>>, TransitionRefusal<'a>> {
        Ok(self.active()?.with_phase(Selected(selection)))
    }
}

impl<'a> Live<'a, Selected<'a>> {
    pub(crate) fn prepare(
        self,
        members: Vec<cg::PreparedMember<'a>>,
    ) -> Result<Live<'a, Prepared<'a>>, TransitionRefusal<'a>> {
        let selected = self.active()?;
        let job = selected.phase.0.job();
        if members.is_empty() || members.len() != job.member_count() {
            return Err(TransitionRefusal::Member);
        }
        for (position, member) in members.iter().enumerate() {
            if position != member.position()
                || !std::ptr::eq(job.obligation(), member.job().obligation())
            {
                return Err(TransitionRefusal::Member);
            }
        }
        Ok(selected.active()?.with_phase(Prepared(members)))
    }
}

impl<'a> Live<'a, Prepared<'a>> {
    pub(crate) fn admit_emission(
        self,
        artifacts: &'a [Artifact],
        scope: &[EmittedMemberScope<'a>],
        limits: ValueLimits,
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
            return Err(TransitionRefusal::Evidence);
        }
        let bounds = active.budget.scoped_bounds(limits);
        let scope = match active.phase.0[0].job().admit_emitted_scope(
            active.index,
            active.backend,
            scope,
            &bounds,
            active.budget.memory(),
        ) {
            Ok(scope) => scope,
            Err(ProofSelectionRefusal::Stopped(stop)) => {
                let record = match StopRecord::from_kernel(stop, "storage.workspace_bytes") {
                    Ok(record) => record,
                    Err(failure) => {
                        return Err(TransitionRefusal::Selection(
                            ProofSelectionRefusal::Stopped(failure.0),
                        ));
                    }
                };
                return Err(TransitionRefusal::Stop(active.stop(record)));
            }
            Err(refusal) => return Err(TransitionRefusal::Selection(refusal)),
        };
        let Live {
            index,
            backend,
            budget,
            phase: Prepared(members),
        } = active;
        Live {
            index,
            backend,
            budget,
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
        let Live {
            index,
            backend,
            budget,
            phase,
        } = self.active()?;
        Ok(Live {
            index,
            backend,
            budget,
            phase: Running(phase),
        })
    }
}

impl<'a> Live<'a, Running<'a>> {
    pub(crate) fn execute(
        self,
        limits: ValueLimits,
        execute: impl FnOnce(
            &mut LinkedInvocation<'a>,
            &[Artifact],
            &[cg::PreparedMember<'a>],
            &'a cg::ProofBudget,
        )
            -> Result<(Event<'a>, Vec<LinkedMemberReport>), TransitionRefusal<'a>>,
    ) -> Result<Live<'a, Classified<'a>>, TransitionRefusal<'a>> {
        let Live {
            index,
            backend,
            budget,
            phase:
                Running(Emitted {
                    artifacts,
                    members,
                    scope,
                }),
        } = self.active()?;
        let required = scope.member_count();
        let bounds = budget.scoped_bounds(limits);
        let mut invocation = match LinkedInvocation::start(scope, &bounds, budget.memory()) {
            Ok(invocation) => invocation,
            Err(stop) => {
                let record = StopRecord::from_kernel(stop, "storage.workspace_bytes").map_err(
                    |failure| {
                        TransitionRefusal::Selection(ProofSelectionRefusal::Stopped(failure.0))
                    },
                )?;
                return Err(TransitionRefusal::Stop(Live {
                    index,
                    backend,
                    budget,
                    phase: Stopping(budget.stop(record)),
                }));
            }
        };
        let result = execute(&mut invocation, artifacts, &members, budget);
        if let Err(stop) = budget.poll() {
            return Err(TransitionRefusal::Stop(Live {
                index,
                backend,
                budget,
                phase: Stopping(stop),
            }));
        }
        let (event, proofs) = result?;
        match &event {
            Event::Kani(reports)
                if backend.as_str() == "kani" && complete_reports(reports, required) => {}
            Event::Verus(reports)
                if backend.as_str() == "verus" && complete_reports(reports, required) => {}
            Event::Generated(_)
            | Event::Kani(_)
            | Event::Verus(_)
            | Event::Observed(_)
            | Event::Stopped(_) => return Err(TransitionRefusal::Evidence),
        }
        Ok(Live {
            index,
            backend,
            budget,
            phase: Classified {
                members,
                invocation,
                proofs,
                event,
            },
        })
    }
}

fn complete_reports<R>(reports: &[MemberReport<'_, R>], required: usize) -> bool {
    reports.len() == required
        && reports
            .iter()
            .enumerate()
            .all(|(position, report)| position == report.position)
}

impl<'a> Live<'a, Classified<'a>> {
    pub(crate) fn confirm(
        self,
        member: usize,
        inputs: &'a [NamedInput],
    ) -> Result<Live<'a, Confirming<'a>>, TransitionRefusal<'a>> {
        let Live {
            index,
            backend,
            budget,
            phase,
        } = self.active()?;
        if !matches!(phase.event, Event::Kani(reports) if reports.get(member).is_some_and(|report| matches!(report.report.outcome, cg::KaniRunOutcome::Falsified { .. })))
        {
            return Err(TransitionRefusal::Evidence);
        }
        Ok(Live {
            index,
            backend,
            budget,
            phase: Confirming {
                classified: phase,
                member,
                inputs,
            },
        })
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        if matches!(
            record.value(),
            TerminalValue::Proved { .. } | TerminalValue::Refuted
        ) {
            return Err(TransitionRefusal::Evidence);
        }
        self.active()?.retain(record)
    }

    pub(crate) fn prove(self) -> Result<Settled, TransitionRefusal<'a>> {
        let active = self.active()?;
        match active.phase.event {
            Event::Kani(reports)
                if reports.iter().all(|report| {
                    matches!(report.report.outcome, cg::KaniRunOutcome::Verified)
                }) => {}
            Event::Verus([report])
                if matches!(
                    report.report.outcome,
                    cg::verus_run::VerusRunOutcome::Proved
                ) => {}
            Event::Generated(_)
            | Event::Kani(_)
            | Event::Verus(_)
            | Event::Observed(_)
            | Event::Stopped(_) => {
                return Err(TransitionRefusal::Evidence);
            }
        }
        let record = settle_linked_proof(active.phase.invocation, active.phase.proofs)
            .map_err(|_| TransitionRefusal::Evidence)?;
        Settled::retain(active.index, active.backend, record)
    }
}

impl<'a> Live<'a, Confirming<'a>> {
    pub(crate) fn owed_evidence(&self) -> (&Event<'a>, ReplayNeed<'_>, &AdmittedProofScope<'a>) {
        let need = match self.phase.classified.members[self.phase.member].invocation() {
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
    use super::{complete_reports, MemberReport};
    use ix_trace_rs::trace;

    #[test]
    #[trace("FSpec-FR-331-AC-99")]
    fn member_reports_cannot_omit_duplicate_or_reorder_the_original_census() {
        let report = |position| MemberReport {
            position,
            report: &(),
        };
        assert!(complete_reports(&[report(0), report(1)], 2));
        assert!(!complete_reports(&[report(0)], 2));
        assert!(!complete_reports(&[report(0), report(0)], 2));
        assert!(!complete_reports(&[report(1), report(0)], 2));
        assert!(!complete_reports(&[report(0), report(1), report(2)], 2));
    }
}
