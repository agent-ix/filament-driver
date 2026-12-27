// SPDX-License-Identifier: AGPL-3.0-or-later
//! Consuming boundaries for an admitted linked Rust proof.

use filament_contract_codegen as cg;
use filament_exact::{StopRecord, ValueLimits};
use fsl_foundation::{BackendId, RequestIndex};
use fsl_package::{AdmittedProofScope, EmittedMemberScope, PreparedProof, ProofSelectionRefusal};
use fsl_replay_base::proof_result::TerminalValue;
use fsl_replay_settle::TerminalRecord;

use cg::core::artifact::Artifact;
use cg::function_runner::{ConcreteObservation, NamedInput};

/// The only execution evidence accepted by the linked state transitions.
pub(crate) enum Event<'a> {
    Generated(&'a [Artifact]),
    Kani(&'a cg::KaniExecutionEvidence),
    Verus(&'a cg::verus_run::VerusRunResult),
    Observed(&'a ConcreteObservation),
    Stopped(&'a StopRecord),
}

/// The original evidence owed to the FSL result owner.
pub(crate) enum ReplayNeed<'a> {
    Inputs(&'a [NamedInput]),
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
pub(crate) struct Prepared<'a>(cg::PreparedMember<'a>);
pub(crate) struct Emitted<'a> {
    artifacts: &'a [Artifact],
    member: cg::PreparedMember<'a>,
    scope: AdmittedProofScope,
}
pub(crate) struct Running<'a>(Emitted<'a>);
pub(crate) struct Classified<'a> {
    member: cg::PreparedMember<'a>,
    scope: AdmittedProofScope,
    event: Event<'a>,
}
pub(crate) struct Confirming<'a> {
    classified: Classified<'a>,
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
        if record.request_index() != self.index || record.backend() != Some(self.backend) {
            return Err(TransitionRefusal::Evidence);
        }
        Ok(Settled(record))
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
        member: cg::PreparedMember<'a>,
    ) -> Result<Live<'a, Prepared<'a>>, TransitionRefusal<'a>> {
        let selected = self.active()?;
        if !std::ptr::eq(
            selected.phase.0.job().obligation(),
            member.job().obligation(),
        ) {
            return Err(TransitionRefusal::Member);
        }
        Ok(selected.with_phase(Prepared(member)))
    }
}

impl<'a> Live<'a, Prepared<'a>> {
    pub(crate) fn admit_emission(
        self,
        artifacts: &'a [Artifact],
        scope: &[EmittedMemberScope<'_>],
        limits: ValueLimits,
    ) -> Result<Live<'a, Emitted<'a>>, TransitionRefusal<'a>> {
        let active = self.active()?;
        let bounds = active.budget.scoped_bounds(limits);
        let scope =
            match active
                .phase
                .0
                .job()
                .admit_emitted_scope(scope, &bounds, active.budget.memory())
            {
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
            phase: Prepared(member),
        } = active;
        Live {
            index,
            backend,
            budget,
            phase: Emitted {
                artifacts,
                member,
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
    pub(crate) fn classify(
        self,
        event: Event<'a>,
    ) -> Result<Live<'a, Classified<'a>>, TransitionRefusal<'a>> {
        let active = self.active()?;
        match &event {
            Event::Kani(_) if active.backend.as_str() == "kani" => {}
            Event::Verus(_) if active.backend.as_str() == "verus" => {}
            Event::Generated(_)
            | Event::Kani(_)
            | Event::Verus(_)
            | Event::Observed(_)
            | Event::Stopped(_) => return Err(TransitionRefusal::Evidence),
        }
        let Live {
            index,
            backend,
            budget,
            phase: Running(emitted),
        } = active;
        Ok(Live {
            index,
            backend,
            budget,
            phase: Classified {
                member: emitted.member,
                scope: emitted.scope,
                event,
            },
        })
    }
}

impl<'a> Live<'a, Classified<'a>> {
    pub(crate) fn confirm(
        self,
        inputs: &'a [NamedInput],
    ) -> Result<Live<'a, Confirming<'a>>, TransitionRefusal<'a>> {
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
            phase: Confirming {
                classified: phase,
                inputs,
            },
        })
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
        if matches!(record.value().native_value(), TerminalValue::Refuted) {
            return Err(TransitionRefusal::Evidence);
        }
        self.active()?.retain(record)
    }
}

impl<'a> Live<'a, Confirming<'a>> {
    pub(crate) fn owed_evidence(&self) -> (&Event<'a>, ReplayNeed<'_>, &AdmittedProofScope) {
        let need = match self.phase.classified.member.invocation() {
            cg::Invocation::InputsOnly => ReplayNeed::Inputs(self.phase.inputs),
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
            &self.phase.classified.scope,
        )
    }

    pub(crate) fn settle(self, record: TerminalRecord) -> Result<Settled, TransitionRefusal<'a>> {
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
    pub(crate) fn into_record(self) -> TerminalRecord {
        self.0
    }
}
