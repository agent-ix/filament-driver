// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed fixture payloads for the execution provider carrier. The real
//! generator/evaluator owns the production payload encoding.

use filament_driver::execution_provider::{ExecutionBatch, ExecutionReply, ExecutionSettlement};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Case {
    Healthy,
    Undefined,
    Denied,
    Cancelled,
    Unavailable,
    UnsupportedHardware,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub case: Case,
    pub work_limit: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub family: String,
    pub occurrence: String,
    pub span_ordinal: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    True,
    UndefinedDivisionByZero,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Stop {
    Denied {
        event: Event,
        ordinal: u64,
        limit: u64,
        consumed: u64,
        next: u64,
        attempted_total: u64,
    },
    Cancelled {
        pending: Event,
        ordinal: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreparationFailure {
    ToolchainUnavailable,
    UnsupportedHardware,
}

pub type Settlement = ExecutionSettlement<Event, u64, Outcome, Stop, String, PreparationFailure>;
pub type Request = ExecutionBatch<String, Input, u64>;
pub type Reply = ExecutionReply<String, Settlement>;
