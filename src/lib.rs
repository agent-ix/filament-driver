// SPDX-License-Identifier: AGPL-3.0-or-later
//! `filament-driver`: the orchestrating driver crate (ADR-011 §6.1 driver row,
//! T-13; ADR-012 §7; FR-001).
//!
//! The driver is the one crate that calls both FSL and CG. It lives
//! downstream of both, because CG depends on FSL (`fsl-replay`) as a normal
//! edge and Cargo refuses a package cycle. No FSL or CG crate depends on it.
//!
//! [`drive`] runs one request through these steps, in this order:
//!
//! 1. S1 to S4: FSL's typed `parse`, `select` and `check` operations.
//! 2. E4: FSL's `package` operation emits the `filament.checked-package/v2`
//!    bytes ([`Driven::emitted`]).
//! 3. The `route` candidate step: each item's candidate set. The items are
//!    not supplied by the caller: they are written from the compiled unit's
//!    own checked requirement records
//!    (`fsl_package::CheckedPackage::graph().requirements()`, FR-062,
//!    FR-075), one item per record in occurrence-key order
//!    (`fsl_route::request::items_from_requirements`).
//! 4. The pre-negotiation conversion (ADR-012 §7.2, MD-2): every registered
//!    descriptor goes through CG's origin-aware conversion
//!    (`BackendKind::from_descriptor`). Unknown linked identities are refused
//!    with `invalid_capability`/`unknown-backend`, naming each unconverted id
//!    in bytewise order; process identities retain their FSL-admitted origin.
//! 5. E7: CG `negotiate_contract_package` over the FR-330 positions and FR-331 envelope built
//!    from the registry and the candidate sets.
//! 6. The `route` routing step, after negotiation, over the items settled
//!    `supported` only. Each routed item carries its `BackendId` and its CG
//!    backend kind ([`Routed`]).
//! 7. CG generation: `generate_routed` over the routed items, each with its
//!    request index, its node, its routed backend and its CG kind, and the
//!    caller's [`GenerationInput`]. The node is the E5 package's
//!    `CheckedNodeId` whose structural identity equals the item's `NodeKey`.
//!
//! E5 runs after step 2: IR's checked-package reader admits the emitted v2
//! bytes ([`Driven::checked`]).
//!
//! Command-level refusals are [`DriverRefusal`]. AGE-394 (the lifecycle and CLI
//! design) renders them.
//!
//! The registry is an ordinary value the caller builds with
//! [`build_registry`] or [`build_linked_providers`] and passes in. A
//! [`LinkedProviders`] value can append already-admitted process descriptors
//! to that same registry before negotiation. It is never global state
//! (ADR-012 §7.1).

#![forbid(unsafe_code)]

mod analyze;
pub mod cache;
mod drive;
pub mod execute;
mod frame_replay;
mod handoff;
pub mod limits;
pub mod monitor;
pub mod monitor_refusal;
pub mod outcome;
mod process_provider;
pub mod provider;
pub mod qualification;
mod refusal;
mod registry;
mod upstream;

/// The version of this crate, the tool version the linked Kani manifest reports.
pub const DRIVER_VERSION: &str = env!("CARGO_PKG_VERSION");

pub use analyze::{analyze, run_engines, AnalyzeNegotiation};
pub use cache::{
    run_cached, Cache, CacheCodecError, CacheEligibility, CacheExclusion, CacheFault, CacheLookup,
    CacheOperation, CacheRequest, CacheRequestError, CacheValueCodec, CacheWriteOutcome,
    CachedRunError,
};
pub use drive::{
    drive, CompileInput, Driven, GenerateDriver, GeneratePreparedState, GenerationInput,
    ItemRefusal, KaniInput, Routed, ScalarExecution, ScalarExecutionInput, ScalarNativeInput,
};
pub use execute::{execute, ExecutionEngine, ExecutionFailure, ExecutionRequest, ExecutionResult};
pub use filament_contract_codegen::RoutedItemOutput;
pub use filament_contract_codegen::{Candidate, ProofCeilings};
/// Original checked-package reader and model types used by monitor preparation.
pub use filament_contract_model as contract_model;
/// Original runtime program and monitor types returned by preparation.
pub use filament_contract_runtime as runtime;
pub use frame_replay::{FrameReplayFailure, FrameReplayFailureCode};
/// Original producer for the monitor root supplied to preparation.
pub use fsl_analyze::monitor_root;
/// Original model intake for the selected monitor source packages.
pub use fsl_model_intake as model_intake;
/// Original package emission and retained producer witnesses.
pub use fsl_package as package;
/// Original monitor subject, target, cancellation and source identity types.
pub use fsl_replay as replay;
/// Original checked source and library types used by monitor compilation.
pub use fsl_semantics as semantics;
pub use fsl_semantics::model::object_environment::ObjectEnvironment;
pub use limits::{LimitError, LimitOverrides};
pub use process_provider::{
    ProcessProvider, ProcessProviderLimits, ProcessProviderRequest, ProcessProviderSession,
};
pub use provider::{
    KaniExecutionLimits, KaniProvider, KaniProviderFailure, KaniProviderResults, Provider,
    ProviderItemFailure, ProviderItemResult, ProviderLimits, ProviderOutcomeError, ProviderRequest,
    ProviderResults, ProviderTerminalError,
};
pub use refusal::{
    DriverFault, DriverRefusal, DriverStage, OutcomeKind, PackageReadDiagnostic,
    PackageReadFailure, PackageReadLimit, PackageReadLocation, RequirementRecordUnresolvedCause,
};
pub use registry::{
    build_linked_providers, build_registry, AdmittedRegistry, LinkedProviders, ProviderManifest,
};
pub use upstream::{FslCg, Upstream};
