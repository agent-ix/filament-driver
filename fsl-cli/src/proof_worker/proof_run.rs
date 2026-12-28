// SPDX-License-Identifier: AGPL-3.0-or-later
//! FSL's admission and terminal payloads on the private worker channel.

use std::num::NonZeroU64;

use fsl_command::command::{RecoveryCommitment, RecoveryLimits, RunLimits};
use serde::{Deserialize, Serialize};

use super::{AcknowledgedWorker, BootstrappedWorker, ChannelError};

pub(crate) const ENTRY: &str = "--private-fsl-proof-worker";
pub(crate) const BOOTSTRAP_BYTES: usize = 512;
const COMMITMENT_BYTES: usize = 4096;
const RECEIPT_BYTES: usize = 16 * 1024 * 1024;
const WORKSPACE_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const ADMISSION_BYTES: usize = RECEIPT_BYTES + 2 * 1024 * 1024 + COMMITMENT_BYTES + 16;
pub(crate) const TERMINAL_BYTES: usize = RECEIPT_BYTES + COMMITMENT_BYTES + 8;
pub(crate) const HOST_BYTES: NonZeroU64 = NonZeroU64::new(WORKSPACE_BYTES).unwrap();
pub(crate) const OUTCOME_BYTES: u64 = RECEIPT_BYTES as u64;
pub(crate) const WORKER_CAPTURE_BYTES: NonZeroU64 = NonZeroU64::new(2 * 1024 * 1024).unwrap();

/// Control values picked by the original proof supervisor, after root readiness.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bootstrap {
    pub(crate) deadline_nanos: u64,
    pub(crate) memory_bytes: NonZeroU64,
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
    Acknowledged(AcknowledgedWorker<'a>, RecoveryCommitment),
    Closed,
}

impl<'a> Exchange<'a> {
    pub(crate) fn admit(
        &mut self,
        admission: fsl_command::command::ProveAdmission<'_, '_>,
        run: [u8; 32],
        limits: RecoveryLimits,
        exec: &fsl_analyze::analyze::document::EvalContext<'_>,
    ) -> bool {
        let Self::PreAdmission(worker) = std::mem::replace(self, Self::Closed) else {
            return false;
        };
        let binding = admission.recovery_binding(run);
        let Ok(receipt) = admission.project_recovery(binding, limits, exec) else {
            return false;
        };
        let commitment = receipt.commitment();
        let request = admission.opened_request_bytes();
        let Ok(commitment_bytes) = encode_commitment(commitment) else {
            return false;
        };
        let Ok(request_len) = u64::try_from(request.len()) else {
            return false;
        };
        let commitment_len = (commitment_bytes.len() as u64).to_be_bytes();
        let request_len = request_len.to_be_bytes();
        let inventory = [
            commitment_len.as_slice(),
            commitment_bytes.as_slice(),
            request_len.as_slice(),
            request,
            receipt.bytes(),
        ];
        let Ok(acknowledged) = worker.admit_parts(&inventory) else {
            return false;
        };
        *self = Self::Acknowledged(acknowledged, commitment);
        true
    }

    pub(crate) fn send_terminal(self, bytes: &[u8]) -> Result<(), ChannelError<'a>> {
        let Self::Acknowledged(worker, commitment) = self else {
            return Err(ChannelError::Frame);
        };
        let commitment = encode_commitment(commitment).map_err(|_| ChannelError::Frame)?;
        let length = (commitment.len() as u64).to_be_bytes();
        worker.finish_parts(&[&length, &commitment, bytes])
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
}

impl<'a> EarlyRefusal<'a> {
    pub(crate) fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (&kind, payload) = bytes.split_first()?;
        match kind {
            1 => Some(Self::NativeOutcome(payload)),
            2 => Some(Self::ProviderConfiguration(
                std::str::from_utf8(payload).ok()?,
            )),
            _ => None,
        }
    }

    fn kind(&self) -> u8 {
        match self {
            Self::NativeOutcome(_) => 1,
            Self::ProviderConfiguration(_) => 2,
        }
    }

    fn bytes(&self) -> &'a [u8] {
        match self {
            Self::NativeOutcome(bytes) => bytes,
            Self::ProviderConfiguration(reason) => reason.as_bytes(),
        }
    }
}

fn encode_commitment(commitment: RecoveryCommitment) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(&commitment)
}

pub(crate) struct Admission<'a> {
    pub(crate) commitment: RecoveryCommitment,
    pub(crate) request: &'a [u8],
    pub(crate) receipt: &'a [u8],
}

impl<'a> Admission<'a> {
    pub(crate) fn decode(bytes: &'a [u8]) -> Option<Self> {
        let (commitment, body) = decode_commitment(bytes)?;
        let (request, receipt) = split_segment(body, RunLimits::default().request_bytes)?;
        if receipt.is_empty() || receipt.len() > RECEIPT_BYTES {
            return None;
        }
        Some(Self {
            commitment,
            request,
            receipt,
        })
    }
}

pub(crate) fn decode_terminal(bytes: &[u8]) -> Option<(RecoveryCommitment, &[u8])> {
    let (commitment, outcome) = decode_commitment(bytes)?;
    (!outcome.is_empty() && outcome.len() <= RECEIPT_BYTES).then_some((commitment, outcome))
}

fn decode_commitment(bytes: &[u8]) -> Option<(RecoveryCommitment, &[u8])> {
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
