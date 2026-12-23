// SPDX-License-Identifier: AGPL-3.0-or-later
//! One caller-owned storage ledger and cancellation handle serve every phase of
//! a `drive` request, scalar execution included.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use filament_contract_codegen as cg;
use filament_contract_model::{
    CheckedPackageDispatchResult, CheckedPackageEvidence, CheckedPackageReadLimits,
    CheckedPackageV2, ContractPackageV1,
};
use filament_driver::{
    build_registry, drive, CompileInput, DriverRefusal, FslCg, GenerationInput, KaniInput,
    ProviderManifest, ScalarExecutionInput, Upstream,
};
use filament_exact::{Bounds, Cancel, CancelCause, Integer, Stop, StorageBudget, Value};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_foundation::SourceIdentity;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_spine::spine::{AdmittedModels, Call, CallArgument, CheckedUnit, EmittedUnit};
use fsl_route::routing::RouteDisposition;
use fsl_route::Candidate;
use fsl_semantics_model::model::object_environment::ObjectEnvironment;
use ix_trace_rs::trace;

#[path = "common/units.rs"]
#[allow(dead_code)] // only the source fixture is used here
mod units;

/// The real upstream, keeping the bounds and ledger each phase received.
#[derive(Default)]
struct Owners(RefCell<Vec<(Bounds, StorageBudget)>>);

impl Owners {
    fn keep(&self, bounds: &Bounds, storage: &StorageBudget) {
        self.0.borrow_mut().push((bounds.clone(), storage.clone()));
    }
}

impl Upstream for Owners {
    fn has_abstraction_relation(&self, package: &fsl_package_base::CheckedPackage) -> bool {
        FslCg.has_abstraction_relation(package)
    }

    fn export_bindings(
        &self,
        package: &fsl_package_base::CheckedPackage,
        items: &[OccurrenceKey],
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<
        Vec<Result<fsl_package_read::export::BoundItem, fsl_package_read::export::ExportRefusal>>,
        Stop,
    > {
        self.keep(bounds, storage);
        FslCg.export_bindings(package, items, bounds, storage)
    }

    fn compile(
        &self,
        source: SourceIdentity,
        path: &str,
        bytes: &[u8],
        package_name: &str,
        packages: &fsl_model_intake::ModelPackageInput,
        limits: SpineLimits,
        cancel: &Cancel,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<(CheckedUnit, AdmittedModels, EmittedUnit), DriverRefusal> {
        self.keep(bounds, storage);
        FslCg.compile(
            source,
            path,
            bytes,
            package_name,
            packages,
            limits,
            cancel,
            bounds,
            storage,
        )
    }

    fn read_package(
        &self,
        emitted: &EmittedUnit,
        limits: CheckedPackageReadLimits,
        evidence: &CheckedPackageEvidence,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> CheckedPackageDispatchResult {
        self.keep(bounds, storage);
        FslCg.read_package(emitted, limits, evidence, bounds, storage)
    }

    fn backend_kind(&self, descriptor: &cg::NegotiationDescriptor) -> Option<cg::BackendKind> {
        FslCg.backend_kind(descriptor)
    }

    fn negotiate(
        &self,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[cg::ContractRequestPosition],
        envelope: &cg::BackendProviderEnvelope,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<Vec<cg::ContractItemSettlement>, Box<cg::ContractNegotiationError>> {
        self.keep(bounds, storage);
        FslCg.negotiate(source, package, positions, envelope, bounds, storage)
    }

    fn route<'d>(&self, dispositions: &'d [RouteDisposition]) -> Vec<Option<&'d Candidate>> {
        FslCg.route(dispositions)
    }

    fn generate(
        &self,
        generation: &mut cg::GenerationContext,
        source: &CheckedPackageV2,
        package: &ContractPackageV1,
        positions: &[cg::ContractRequestPosition],
        routed: &[cg::RoutedGenerationItem],
        contexts: &cg::GenerationContexts<'_>,
    ) -> Result<cg::RoutedGeneration, cg::RoutedGenerationError> {
        FslCg.generate(generation, source, package, positions, routed, contexts)
    }
}

const BODY: &str = "function inc using v(x: Int[0, 9]): Int[0, 10] pure { x + 1 }\n";

/// The ledger ceiling the scalar call asks for, below the import default.
const CALL_STORAGE_BYTES: u64 = 1 << 22;

fn call(builder_bytes: u64) -> Call {
    Call {
        function: "inc".to_owned(),
        arguments: vec![CallArgument {
            parameter: "x".to_owned(),
            value: Value::Integer(Integer::from(3_i64)),
        }],
        wire_arguments: Vec::new(),
        canonical_values: false,
        snapshot: None,
        accounting: fsl_foundation::setting::default_value_limits(),
        storage: filament_eval::StorageLimits {
            builder_bytes,
            ..filament_eval::StorageLimits::default()
        },
        supplied: Default::default(),
        backend: Default::default(),
        clocks: Default::default(),
        live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
    }
}

/// Drive `BODY` with one scalar call under `cancel`, then hand the result to
/// `inspect`.
fn drive_scalar(
    owners: &Owners,
    call: &Call,
    cancel: Cancel,
    inspect: impl FnOnce(Result<filament_driver::Driven<'_>, DriverRefusal>),
) {
    let source = units::unit(BODY);
    let packages = fsl_model_intake::ModelPackageInput::new();
    let environment = ObjectEnvironment::default().with_population_sizes(BTreeMap::new());
    let registry = build_registry(&[ProviderManifest {
        identity: "kani".to_owned(),
        advertises: vec![(
            Some("value-validity".to_owned()),
            Some("bounded".to_owned()),
        )],
        domains: Some(vec!["integer".to_owned()]),
        bounds: None,
        fairness_kinds: None,
        wire: None,
    }])
    .expect("the kani manifest registers");
    inspect(drive(
        owners,
        CompileInput {
            source: SourceIdentity::new("agent-ix", "request-owner"),
            path: "unit.native",
            bytes: source.as_bytes(),
            package_name: "request-owner",
            packages: &packages,
            limits: SpineLimits::default(),
            cancel,
        },
        &registry,
        None,
        GenerationInput {
            kani: Some(KaniInput {
                ceilings: cg::ProofCeilings {
                    memory_bytes: NonZeroU64::new(64 * 1024 * 1024).expect("positive"),
                    wall_clock: Duration::from_secs(30),
                },
                subject_path: "crate::subject",
                unwind: 1,
            }),
            scalar_execution: Some(ScalarExecutionInput {
                call,
                replay_limits: fsl_replay_base::bounds::ReplayLimits::default(),
                environment: &environment,
                native: None,
            }),
        },
    ));
}

#[test]
#[trace("FR-020-AC-2")]
fn every_phase_shares_the_callers_ledger_ceiling_and_cancel_handle() {
    let owners = Owners::default();
    let cancel = Cancel::new();
    let call = call(CALL_STORAGE_BYTES);
    drive_scalar(&owners, &call, cancel.clone(), |result| {
        let driven = result.expect("the run completes");
        let executions = driven.scalar_executions();
        assert_eq!(executions.len(), 1);
        assert_eq!(executions[0].storage_bytes(), CALL_STORAGE_BYTES);
        assert_eq!(executions[0].cancel(), &cancel);

        let owners = owners.0.borrow();
        assert!(owners.len() >= 3, "compile, package read and negotiate");
        let before = owners[0].1.live();
        let lease = owners[owners.len() - 1]
            .1
            .reserve(7)
            .expect("the request ledger has room for seven bytes");
        for (_, storage) in owners.iter() {
            assert_eq!(storage.bound(), CALL_STORAGE_BYTES);
            assert_eq!(storage.live(), before + 7, "one live storage ledger");
        }
        drop(lease);
        cancel.cancel(CancelCause::Requested);
        for (bounds, _) in owners.iter() {
            assert!(
                bounds.poll().is_err(),
                "the caller's handle stops each phase"
            );
        }
    });
}

#[test]
#[trace("FR-020-AC-2")]
fn the_scalar_call_storage_ceiling_already_governs_compilation() {
    let owners = Owners::default();
    let call = call(1);
    drive_scalar(&owners, &call, Cancel::new(), |result| {
        let refusal = result.expect_err("one byte cannot hold the compiled unit");
        assert!(
            matches!(refusal.stage(), filament_driver::DriverStage::Compile(_)),
            "{refusal:?}"
        );
    });
}
