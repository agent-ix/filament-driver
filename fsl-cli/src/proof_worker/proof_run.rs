// SPDX-License-Identifier: AGPL-3.0-or-later
//! FSL's admission and terminal payloads on the private worker channel.

use std::num::NonZeroU64;

use filament_exact::{Needed, PhysicalStop, Stop, StorageClass};
use fsl_analyze::analyze::document::prove_recovery::ProofProjectionLimit;
use fsl_command::command::{
    NativeProofTerminal, NativeTerminalCommitment, RecoveryCommitment, RecoveryLimits,
    RecoveryRefusal, RunLimits,
};
use serde::{Deserialize, Serialize};

use super::{AcknowledgedWorker, BootstrappedWorker, ChannelError};

pub(crate) const ENTRY: &str = "--private-fsl-proof-worker";
pub(crate) const BOOTSTRAP_BYTES: usize = 512;
const COMMITMENT_BYTES: usize = 4096;
const RECEIPT_BYTES: usize = 16 * 1024 * 1024;
const WORKSPACE_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const ADMISSION_BYTES: usize = RECEIPT_BYTES + COMMITMENT_BYTES + 8;
const RENDER_BYTES: usize = 64 * 1024;
pub(crate) const TERMINAL_BYTES: usize = RECEIPT_BYTES + RENDER_BYTES + COMMITMENT_BYTES + 17;
pub(crate) const HOST_BYTES: NonZeroU64 = NonZeroU64::new(WORKSPACE_BYTES).unwrap();

pub(crate) fn custody_bytes() -> usize {
    RunLimits::default().request_bytes
}

/// Control values picked by the original proof supervisor, after root readiness.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bootstrap {
    pub(crate) deadline_nanos: u64,
    pub(crate) intake_nanos: u64,
    pub(crate) confirmed_hard_cap: NonZeroU64,
}

pub(crate) fn recovery_limits(workspace_bytes: u64) -> RecoveryLimits {
    let run = RunLimits::default();
    RecoveryLimits {
        bytes: RECEIPT_BYTES as u64,
        meaning_bytes: run.dependent_bytes.saturating_add(run.request_bytes) as u64,
        projected_nodes: fsl_foundation::setting::DEFAULT_OUTPUT_PROJECTED_NODES,
        workspace_bytes: workspace_bytes.min(WORKSPACE_BYTES),
    }
}

pub(crate) enum Exchange<'a> {
    PreAdmission(BootstrappedWorker<'a>),
    Acknowledged(AcknowledgedWorker<'a>),
    Closed,
}

impl<'a> Exchange<'a> {
    pub(crate) fn admit(
        &mut self,
        admission: fsl_command::command::ProveAdmission<'_, '_>,
        run: [u8; 32],
        limits: RecoveryLimits,
        exec: &fsl_analyze::analyze::document::EvalContext<'_>,
    ) -> Result<Option<RecoveryCommitment>, RecoveryRefusal> {
        if !matches!(self, Self::PreAdmission(_)) {
            return Ok(None);
        }
        let binding = admission.recovery_binding(run);
        let receipt = admission.project_recovery(binding, limits, exec)?;
        let commitment = receipt.commitment();
        let commitment_bytes =
            serde_json::to_vec(&commitment).map_err(|_| RecoveryRefusal::Malformed)?;
        let commitment_len = (commitment_bytes.len() as u64).to_be_bytes();
        let Self::PreAdmission(worker) = std::mem::replace(self, Self::Closed) else {
            return Ok(None);
        };
        let inventory = [
            commitment_len.as_slice(),
            commitment_bytes.as_slice(),
            receipt.bytes(),
        ];
        let Ok(acknowledged) = worker.admit_parts(&inventory) else {
            return Ok(None);
        };
        *self = Self::Acknowledged(acknowledged);
        Ok(Some(commitment))
    }

    pub(crate) fn send_terminal(
        self,
        terminal: &NativeProofTerminal,
    ) -> Result<(), ChannelError<'a>> {
        let Self::Acknowledged(worker) = self else {
            return Err(ChannelError::Frame);
        };
        let commitment =
            serde_json::to_vec(&terminal.commitment()).map_err(|_| ChannelError::Frame)?;
        let commitment_length = (commitment.len() as u64).to_be_bytes();
        let outcome = terminal.outcome_bytes();
        let outcome_length = (outcome.len() as u64).to_be_bytes();
        worker.finish_parts(&[
            &[1],
            &commitment_length,
            &commitment,
            &outcome_length,
            outcome,
            terminal.render_bytes(),
        ])
    }

    pub(crate) fn send_failure(self, failure: TerminalFailure) -> Result<(), ChannelError<'a>> {
        let Self::Acknowledged(worker) = self else {
            return Err(ChannelError::Frame);
        };
        let failure = serde_json::to_vec(&failure).map_err(|_| ChannelError::Frame)?;
        worker.finish_parts(&[&[2], &failure])
    }

    pub(crate) fn send_early(self, reason: EarlyRefusal<'_>) -> Result<(), ChannelError<'a>> {
        let Self::PreAdmission(worker) = self else {
            return Err(ChannelError::Frame);
        };
        worker.refuse_parts(&[&[reason.kind()], reason.bytes()])
    }
}

pub(crate) enum EarlyRefusal<'a> {
    NativeOutcome(&'a [u8]),
    ProviderConfiguration(&'a str),
    ProjectionLimit,
}

impl<'a> EarlyRefusal<'a> {
    pub(crate) fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (&kind, payload) = bytes.split_first()?;
        match kind {
            1 => Some(Self::NativeOutcome(payload)),
            2 => Some(Self::ProviderConfiguration(
                std::str::from_utf8(payload).ok()?,
            )),
            3 if payload.is_empty() => Some(Self::ProjectionLimit),
            _ => None,
        }
    }

    fn kind(&self) -> u8 {
        match self {
            Self::NativeOutcome(_) => 1,
            Self::ProviderConfiguration(_) => 2,
            Self::ProjectionLimit => 3,
        }
    }

    fn bytes(&self) -> &'a [u8] {
        match self {
            Self::NativeOutcome(bytes) => bytes,
            Self::ProviderConfiguration(reason) => reason.as_bytes(),
            Self::ProjectionLimit => &[],
        }
    }
}

pub(crate) struct Admission<'a> {
    pub(crate) commitment: RecoveryCommitment,
    pub(crate) receipt: &'a [u8],
}

impl<'a> Admission<'a> {
    pub(crate) fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (commitment, receipt) = decode_commitment(bytes)?;
        if receipt.is_empty() || receipt.len() > RECEIPT_BYTES {
            return None;
        }
        Some(Self {
            commitment,
            receipt,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum TerminalFailure {
    UnsupportedEvidence,
    ProjectionLimit,
    ChargedProjection(ProofProjectionLimit),
    WorkspaceLimit { bound: u64, requested: WireNeeded },
}

impl TerminalFailure {
    pub(crate) fn from_workspace_stop(stop: Stop) -> Option<Self> {
        let Stop::Physical(PhysicalStop::WorkspaceLimit {
            bound, requested, ..
        }) = stop
        else {
            return None;
        };
        let requested = match requested {
            Needed::Exact(bytes) => WireNeeded::Exact(bytes),
            Needed::AtLeast(bytes) => WireNeeded::AtLeast(bytes),
            Needed::Unrepresentable => WireNeeded::Unrepresentable,
        };
        Some(Self::WorkspaceLimit { bound, requested })
    }

    pub(crate) fn workspace_stop(self, hard_cap: u64) -> Option<Stop> {
        let Self::WorkspaceLimit { bound, requested } = self else {
            return None;
        };
        if bound > hard_cap {
            return None;
        }
        let requested = match requested {
            WireNeeded::Exact(bytes) if bytes > bound => Needed::Exact(bytes),
            WireNeeded::AtLeast(bytes) if bytes > bound => Needed::AtLeast(bytes),
            WireNeeded::Unrepresentable => Needed::Unrepresentable,
            _ => return None,
        };
        Some(Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Workspace,
            bound,
            requested,
        }))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum WireNeeded {
    Exact(u64),
    AtLeast(u64),
    Unrepresentable,
}

pub(crate) enum Terminal<'a> {
    Native {
        commitment: NativeTerminalCommitment,
        outcome: &'a [u8],
        render: &'a [u8],
    },
    Failed(TerminalFailure),
}

impl<'a> Terminal<'a> {
    pub(crate) fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (&kind, body) = bytes.split_first()?;
        match kind {
            1 => {
                let (commitment, body) = decode_commitment(body)?;
                let (outcome, render) = split_segment(body, RECEIPT_BYTES)?;
                (render.len() <= RENDER_BYTES).then_some(Self::Native {
                    commitment,
                    outcome,
                    render,
                })
            }
            2 if body.len() <= COMMITMENT_BYTES => {
                Some(Self::Failed(serde_json::from_slice(body).ok()?))
            }
            _ => None,
        }
    }
}

fn decode_commitment<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<(T, &[u8])> {
    let (commitment, body) = split_segment(bytes, COMMITMENT_BYTES)?;
    Some((serde_json::from_slice(commitment).ok()?, body))
}

fn split_segment(bytes: &[u8], ceiling: usize) -> Option<(&[u8], &[u8])> {
    let (length, body) = bytes.split_first_chunk::<8>()?;
    let length = usize::try_from(u64::from_be_bytes(*length)).ok()?;
    if length == 0 || length > ceiling {
        return None;
    }
    body.split_at_checked(length)
}

#[cfg(test)]
mod tests {
    use super::{Bootstrap, ProofProjectionLimit, Terminal, TerminalFailure, BOOTSTRAP_BYTES};
    use ix_trace_rs::trace;
    use std::num::NonZeroU64;

    #[test]
    #[trace("FSpec-FR-833-AC-28")]
    fn bootstrap_requires_and_preserves_the_original_intake_timestamp() {
        let bootstrap = Bootstrap {
            deadline_nanos: 12_000_000_001_000_001,
            intake_nanos: 12_000_000_000_000_001,
            confirmed_hard_cap: NonZeroU64::new(4096).unwrap(),
        };
        let bytes = serde_json::to_vec(&bootstrap).unwrap();
        assert!(bytes.len() <= BOOTSTRAP_BYTES);
        let decoded: Bootstrap = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.intake_nanos, bootstrap.intake_nanos);
        assert_eq!(decoded.deadline_nanos, bootstrap.deadline_nanos);
        assert_eq!(decoded.confirmed_hard_cap, bootstrap.confirmed_hard_cap);
        assert!(serde_json::from_slice::<Bootstrap>(
            br#"{"deadline_nanos":12000000001000001,"confirmed_hard_cap":4096}"#,
        )
        .is_err());
    }

    #[test]
    #[trace("FSpec-FR-833-AC-12")]
    fn charged_projection_terminal_has_a_closed_measured_payload() {
        let bytes =
            b"\x02{\"ChargedProjection\":{\"ReplayBytes\":{\"bound\":4096,\"needed\":4097}}}";
        assert!(matches!(
            Terminal::decode(bytes),
            Some(Terminal::Failed(TerminalFailure::ChargedProjection(
                ProofProjectionLimit::ReplayBytes {
                    bound: 4096,
                    needed: 4097
                }
            )))
        ));
        let nodes = b"\x02{\"ChargedProjection\":{\"ProjectedNodes\":{\"bound\":64,\"consumed\":60,\"requested\":5}}}";
        assert!(matches!(
            Terminal::decode(nodes),
            Some(Terminal::Failed(TerminalFailure::ChargedProjection(
                ProofProjectionLimit::ProjectedNodes {
                    bound: 64,
                    consumed: 60,
                    requested: 5
                }
            )))
        ));
        let extra = b"\x02{\"ChargedProjection\":{\"ReplayBytes\":{\"bound\":4096,\"needed\":4097,\"setting\":\"storage.workspace_bytes\"}}}";
        assert!(Terminal::decode(extra).is_none());
    }
}
