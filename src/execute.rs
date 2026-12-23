// SPDX-License-Identifier: AGPL-3.0-or-later
//! The driver's selected FSL execution engine (FR-004).

use filament_eval::StopAtStep;
use filament_exact::Cancel;
use filament_semantic_value::catalog::Category;
use fsl_command::outcome_format::outcome_document_bytes;
use fsl_foundation::exec::{Exec, StorageOwner};
use fsl_foundation::Code;
use fsl_foundation::SourceIdentity;
use fsl_replay::OutcomeDocument;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
use fsl_replay_base::result::CauseCodecError;
use fsl_package_write::UseEmissionBudget;
use fsl_replay_spine::spine::{Call, CallExecution, CallOutcome, DependencyInput, RunRefusal};
use fsl_semantics_model::model::object_environment::ObjectEnvironment;
use ix_trace_rs::implements;

/// The setting a stop at the request-owned storage budget names.
const BUILDER_BYTES: &str = "storage.builder_bytes";

/// The engine selected for one execution request.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExecutionEngine {
    /// FSL's linked interpreter.
    #[default]
    Interpreter,
    /// AOT execution, when linked into the binary.
    Aot,
    /// JIT execution, when linked into the binary.
    Jit,
}

impl ExecutionEngine {
    /// Parse FR-004's closed engine selector.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "interpreter" => Ok(Self::Interpreter),
            "aot" => Ok(Self::Aot),
            "jit" => Ok(Self::Jit),
            _ => Err(format!(
                "unknown engine `{value}`; engines are interpreter, aot, jit"
            )),
        }
    }

    /// The CLI spelling for this engine.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interpreter => "interpreter",
            Self::Aot => "aot",
            Self::Jit => "jit",
        }
    }
}

impl std::fmt::Display for ExecutionEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One invocation of FSL's typed run operation.
pub struct ExecutionRequest<'a> {
    /// Source authority and revision labels.
    pub source: SourceIdentity,
    /// Display path passed to FSL; the driver does not derive identity from it.
    pub path: &'a str,
    /// Complete source bytes.
    pub bytes: &'a [u8],
    /// The checked package's name.
    pub package_name: &'a str,
    /// Domain package documents by model identity.
    pub packages: &'a fsl_model_intake::ModelPackageInput,
    /// Caller-supplied library dependencies.
    pub dependencies: &'a DependencyInput,
    /// Effective lifecycle limits.
    pub limits: SpineLimits,
    /// The named function and its admitted values.
    pub call: Call,
    /// Request-selected integer-division law, when the native-run request supplies one.
    pub integer_division: Option<filament_checked::integer_division::AdmittedIntegerDivision>,
    /// The caller-owned object context used unchanged by FSL evaluation.
    pub object_environment: &'a ObjectEnvironment,
    /// The caller-owned cancellation handle for this run.
    pub cancel: Cancel,
    /// Engine selection; omitted CLI selection defaults to interpreter.
    pub engine: ExecutionEngine,
}

/// The selected interpreter's typed result.
#[derive(Debug)]
pub struct ExecutionResult {
    /// FSL's unchanged typed execution outcome.
    pub outcome: CallOutcome,
    /// FSL's canonical document for the complete run.
    pub document: OutcomeDocument,
}

impl ExecutionResult {
    /// Serialize FSL's canonical `filament-outcome/1` document for this call.
    /// The driver does not define or translate the document shape.
    pub fn outcome_bytes(
        &self,
    ) -> Result<Vec<u8>, fsl_foundation::canonical_json::CanonicalJsonError> {
        outcome_document_bytes(&self.document)
    }
}

/// Why a selected execution did not produce a typed result.
#[derive(Debug, thiserror::Error)]
pub enum ExecutionFailure {
    /// The requested engine is not linked into this binary.
    #[error("execution engine {0} is not linked into this binary")]
    UnsupportedEngine(ExecutionEngine),
    /// FSL refused compilation or execution.
    #[error("{refusal}")]
    Run {
        /// FSL's unchanged typed run refusal.
        refusal: Box<RunRefusal>,
        /// FSL's canonical document for that run refusal.
        document: Box<OutcomeDocument>,
    },
    /// FSL refused to project the run result within the caller's output budget.
    #[error("FSL could not project the run outcome: {0}")]
    OutcomeProjection(CauseCodecError),
}

impl ExecutionFailure {
    /// The FSL category for this failure.
    pub fn category(&self) -> Category {
        match self {
            Self::UnsupportedEngine(_) => Category::Unsupported,
            Self::Run { refusal, .. } => refusal.category(),
            Self::OutcomeProjection(_) => Category::InternalFailure,
        }
    }

    /// Consume the failure into FSL's native execute document.
    pub fn into_document(self) -> OutcomeDocument {
        match self {
            Self::UnsupportedEngine(engine) => OutcomeDocument::new(
                fsl_replay_base::outcome::label::Operation::Execute,
                None,
                Category::Unsupported,
            )
            .with_diagnostics(vec![OutcomeDiagnostic::new(
                None,
                Code::UnimplementedCapability.as_str(),
                None,
                format!("execution engine {engine} is not linked into this binary"),
            )]),
            Self::Run { document, .. } => *document,
            Self::OutcomeProjection(error) => OutcomeDocument::new(
                fsl_replay_base::outcome::label::Operation::Execute,
                None,
                Category::InternalFailure,
            )
            .with_diagnostics(vec![OutcomeDiagnostic::new(
                None,
                Code::RuntimeInvariant.as_str(),
                None,
                error.to_string(),
            )]),
        }
    }
}

/// This lower-level library entry supplies only FSL's interpreter. It refuses
/// AOT and JIT before compiling the source. The CLI uses FSL's separate
/// command entry for linked JIT execution.
#[implements("FR-004-AC-5", "FR-004-AC-10")]
pub fn execute(request: ExecutionRequest<'_>) -> Result<ExecutionResult, ExecutionFailure> {
    execute_using(request, |run_request, exec| {
        fsl_replay_spine::spine::run_with_exec::<UseEmissionBudget>(run_request, exec)
    })
}

/// [`execute`], stopping before the evaluator dispatch `stop_at` names (the
/// local `--stop-at-step` diagnostic). The injected stop is an incomplete
/// outcome whose record carries the step count; the caller's cancellation
/// handle is untouched.
#[implements("FR-004-AC-10")]
pub fn execute_stopping_at_step(
    request: ExecutionRequest<'_>,
    stop_at: StopAtStep,
) -> Result<ExecutionResult, ExecutionFailure> {
    execute_using(request, |run_request, exec| {
        fsl_replay_spine::spine::run_with_stop_at_step::<UseEmissionBudget>(
            run_request,
            exec,
            stop_at,
        )
    })
}

/// One request-owned `Bounds`, `StorageBudget` and `Cancel` serve the run and
/// the outcome projection, so a stop the run raised and a stop the projection
/// raises draw on the same ledger.
#[implements("FR-004-AC-1")]
fn execute_using(
    request: ExecutionRequest<'_>,
    run: impl FnOnce(
        fsl_replay_spine::spine::RunRequest<'_>,
        &Exec<'_>,
    ) -> Result<CallExecution, Box<RunRefusal>>,
) -> Result<ExecutionResult, ExecutionFailure> {
    if request.engine != ExecutionEngine::Interpreter {
        return Err(ExecutionFailure::UnsupportedEngine(request.engine));
    }
    let bounds = filament_exact::Bounds::new(request.call.accounting, request.cancel.clone());
    let storage = filament_exact::StorageBudget::new(
        filament_exact::StorageClass::Workspace,
        request.call.storage.builder_bytes,
    );
    let exec = Exec::route_root(&bounds, StorageOwner::new(storage.clone(), BUILDER_BYTES));
    let wire_limits = fsl_foundation::identity_text::WireLimits::new(&bounds, &storage);
    let mut run_request = fsl_replay_spine::spine::RunRequest::new(
        fsl_replay_spine::spine::compile::CompileUnit {
            source: request.source.clone(),
            package_name: request.package_name.to_owned(),
            path: request.path,
            bytes: request.bytes,
        },
        request.packages,
        request.dependencies,
        request.limits,
        &request.call,
        request.object_environment,
        &request.cancel,
    );
    run_request.integer_division = request.integer_division;
    let mut outcome = run(run_request, &exec).map(|execution| execution.outcome);
    let mut output_admission = fsl_foundation::budget::OutputAdmission::new(
        fsl_foundation::budget::OutputAdmissionLimits {
            projected_nodes: request.limits.package.projected_nodes,
        },
    );
    let document =
        OutcomeDocument::from_run(&mut outcome, Some((&mut output_admission, &wire_limits)))
            .map_err(ExecutionFailure::OutcomeProjection)?;
    match outcome {
        Ok(outcome) => Ok(ExecutionResult { outcome, document }),
        Err(refusal) => Err(ExecutionFailure::Run {
            refusal,
            document: Box::new(document),
        }),
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod tests {
    use std::sync::LazyLock;

    use filament_exact::Value;
    use filament_exact::{Cancel, CancelCause};
    use filament_semantic_value::catalog::Category;
    use filament_semantic_value::object_closure::ObjectClosure;
    use fsl_command::outcome_format::outcome_document_bytes;
    use fsl_foundation::Setting;
    use fsl_foundation::SourceIdentity;
    use fsl_model_intake::package_input;
    use fsl_replay::OutcomeDocument;
    use fsl_replay_base::limits::spine_limits::SpineLimits;
    use fsl_replay_spine::spine::{Call, CallArgument, CallOutcome, CallValue, DependencyInput};
    use fsl_replay_spine::spine::{CompileRefusal, RunRefusal};
    use fsl_semantics_model::model::dispatch::GeneralizationClosure;
    use fsl_semantics_model::model::domain_package::DomainPackageRecord;
    use fsl_semantics_model::model::object_environment::ObjectEnvironment;
    use fsl_semantics_model::model::population::{
        admit_binding_bounded, BoundedAdmissionOutcome, PopulationAdmissionLimits,
        PopulationDocument, PopulationMember,
    };

    use super::{execute, ExecutionEngine, ExecutionFailure, ExecutionRequest};

    const UNIT: &str = "language \"ix:native\" edition \"1-draft\";\n\
        profile v = \"filament.value.complete/v1\";\n\
        function yes using v(): Boolean pure { true }\n";

    fn value_limits() -> filament_exact::ValueLimits {
        filament_exact::ValueLimits {
            integer_bits: 4096,
            decimal_digits: 4096,
            scale_expansion: 4096,
            text_input_bytes: 1_048_576,
            text_scalars: 1_048_576,
            normalized_scalars: 1_048_576,
            unit_edges: 65_536,
            value_occurrences: 1_048_576,
        }
    }

    fn request(engine: ExecutionEngine, limits: SpineLimits) -> ExecutionRequest<'static> {
        ExecutionRequest {
            source: SourceIdentity::new("filament-driver-test", "unit"),
            package_name: "unit",
            path: "unit.fsl",
            bytes: UNIT.as_bytes(),
            packages: &EMPTY_PACKAGES,
            dependencies: &NO_DEPENDENCIES,
            limits,
            call: Call {
                function: "yes".to_owned(),
                arguments: Vec::new(),
                wire_arguments: Vec::new(),
                canonical_values: false,
                snapshot: None,
                accounting: value_limits(),
                storage: Default::default(),
                supplied: filament_semantic_value::supplied_stop::SuppliedLimits::default(),
                backend: Default::default(),
                clocks: Default::default(),
                live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
            },
            integer_division: None,
            object_environment: &EMPTY_OBJECT_ENVIRONMENT,
            cancel: Cancel::new(),
            engine,
        }
    }

    static EMPTY_PACKAGES: LazyLock<fsl_model_intake::ModelPackageInput> =
        LazyLock::new(fsl_model_intake::ModelPackageInput::new);
    static NO_DEPENDENCIES: LazyLock<DependencyInput> = LazyLock::new(DependencyInput::default);
    static EMPTY_OBJECT_ENVIRONMENT: LazyLock<ObjectEnvironment> =
        LazyLock::new(ObjectEnvironment::default);

    const OBJECT_MODEL_DOCUMENT: &str = r#"{
      "contractVersion": "2.0.0",
      "canonicalization": {"algorithm": "rfc8785-v1"},
      "source": {"identity": "ix://driver/ir608/model", "version": "1.0.0", "dialect": "spec-bundle"},
      "package": {"identity": "driver/ir608-model", "version": "1.0.0", "mappingVersions": [], "profileVersions": []},
      "occurrences": [],
      "extensions": [],
      "constructs": [
        {"kind": {"module": "driver/ir608-model", "name": "entity"}, "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.object-type/v1"}},
        {"kind": {"module": "driver/ir608-model", "name": "population"}, "moduleVersion": "1.0.0", "construct": {"identity": "none", "shape": "record", "members": {}, "meaning": "filament.meaning.model.population/v1"}}
      ],
      "types": [{"identity": "ix://driver/ir608-model/Thing", "displayName": "Thing", "kind": {"module": "driver/ir608-model", "name": "entity"}, "roles": [], "origin": {"generated": {"generatorIdentity": "ix://driver/ir608/model", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/ir608-model/Thing"]}}, "constraints": [], "extensions": [], "unknownPolicy": "reject", "supertypes": [], "fields": [], "operations": []}],
      "populations": [{"identity": "ix://driver/ir608-model/Fleet", "displayName": "Fleet", "kind": {"module": "driver/ir608-model", "name": "population"}, "members": ["ix://driver/ir608-model/Thing"], "extent": "closed", "origin": {"generated": {"generatorIdentity": "ix://driver/ir608-model/Fleet", "generatorVersion": "1.0.0", "inputIdentities": ["ix://driver/ir608-model/Fleet"]}}}]
    }"#;

    struct ObjectContextFixture {
        source: String,
        packages: fsl_model_intake::ModelPackageInput,
        population: filament_exact::PopulationId,
        empty_population_id: filament_exact::PopulationId,
        reference: filament_exact::ObjectReference,
        populated: ObjectEnvironment,
        empty_context: ObjectEnvironment,
        empty_population_env: ObjectEnvironment,
    }

    fn object_context_fixture() -> ObjectContextFixture {
        let cancel = Cancel::new();
        let bounds = filament_exact::Bounds::new(
            fsl_foundation::setting::default_value_limits(),
            cancel.clone(),
        );
        let storage = filament_exact::StorageBudget::new(
            filament_exact::StorageClass::Workspace,
            16 * 1024 * 1024,
        );
        let packages = package_input([OBJECT_MODEL_DOCUMENT.as_bytes()], &bounds, &storage)
            .expect("the fixture is a package");
        let source = "language \"ix:native\" edition \"1-draft\";\n\
             profile v = \"filament.model.complete/v1\";\n\
             model M = \"driver/ir608-model\";\n\
             function query_present using v(p: Population<M::Thing>[1], r: M::Thing): M::Thing pure { lookup<M::Thing>(p, r) absent refused }\n\
             function query_absent using v(p: Population<M::Thing>[1], r: M::Thing): M::Thing pure { lookup<M::Thing>(p, r) absent undefined }\n";
        let source_identity = SourceIdentity::new("filament-driver-test", "object-context");
        let parsed = fsl_replay_spine::spine::parse(
            &fsl_replay_spine::spine::ParseRequest {
                source: &source_identity,
                path: "object-context.fsl",
                bytes: source.as_bytes(),
            },
            SpineLimits::default().source,
            &cancel,
        )
        .expect("model-call source parses")
        .into_value();
        let models = fsl_replay_spine::spine::select(
            &parsed,
            &packages,
            SpineLimits::default().model,
            &bounds,
            &storage,
        )
        .expect("model-call package selects")
        .into_value();
        let checked = fsl_replay_spine::spine::check::<fsl_package_write::UseEmissionBudget>(
            &parsed,
            fsl_replay_spine::spine::UnitCheckOptions::new(
                "object-context".to_owned(),
                &models,
                &DependencyInput::default(),
                SpineLimits::default(),
                &bounds,
                &storage,
            ),
        )
        .expect("model-call source checks")
        .into_value();
        let view = &models.models()[0].view;
        let (type_key, type_identity) = view
            .type_identities()
            .iter()
            .find(|(key, _)| key.node.rsplit('/').next() == Some("Thing"))
            .map(|(key, identity)| (key.clone(), identity.clone()))
            .expect("Thing is declared by the model package");
        let population_key = view
            .domain_package()
            .records
            .iter()
            .find_map(|record| match record {
                DomainPackageRecord::Population(population)
                    if population.key.node.rsplit('/').next() == Some("Fleet") =>
                {
                    Some(population.key.clone())
                }
                _ => None,
            })
            .expect("Fleet is declared by the model package");
        let admit = |members| {
            let document = PopulationDocument {
                model_identity: view.model_selection().identity.clone(),
                members,
            };
            let BoundedAdmissionOutcome::Admitted(binding) = admit_binding_bounded(
                view,
                &document,
                &population_key,
                GeneralizationClosure::Closed,
                Some(1),
                &PopulationAdmissionLimits::default(),
                &bounds,
                &storage,
            )
            .expect("bounded population admission does not stop") else {
                panic!("the fixture population admits");
            };
            binding
        };
        let member = PopulationMember {
            object: "g1".to_owned(),
            type_identity: type_key.clone(),
            field_values: Vec::new(),
        };
        let populated_binding = admit(vec![member]);
        let population = populated_binding.population_id();
        let reference = filament_exact::ObjectReference::construct(
            view.object_universe_of(&type_key)
                .expect("Thing has an object universe")
                .identity(&bounds, &storage)
                .expect("the universe has an identity"),
            type_identity,
            filament_exact::ObjectId::construct("g1".to_owned(), &bounds, &storage)
                .expect("fixture object id is valid"),
            &bounds,
            &storage,
        )
        .expect("the fixture reference is admitted");
        let world = ObjectClosure::new(
            checked.package().checked().scope().types(),
            [(reference.clone(), Vec::new())],
            &[],
            &bounds,
            &storage,
        )
        .expect("the fixture object world closes");
        let populated = ObjectEnvironment::new(world)
            .with_population(populated_binding.clone())
            .expect("the fixture population is recorded");
        let empty_context = ObjectEnvironment::new(ObjectClosure::default())
            .with_population(populated_binding)
            .expect("the same population remains recorded without its object");
        let empty_population_binding = admit(Vec::new());
        let empty_population_id = empty_population_binding.population_id();
        let empty_population_environment = ObjectEnvironment::new(
            ObjectClosure::new(
                checked.package().checked().scope().types(),
                [(reference.clone(), Vec::new())],
                &[],
                &bounds,
                &storage,
            )
            .expect("the lookup object is admitted independently of the empty population"),
        )
        .with_population(empty_population_binding)
        .expect("the empty fixture population is recorded");
        ObjectContextFixture {
            source: source.to_owned(),
            packages,
            population,
            empty_population_id,
            reference,
            populated,
            empty_context,
            empty_population_env: empty_population_environment,
        }
    }

    fn model_request<'a>(
        fixture: &'a ObjectContextFixture,
        environment: &'a ObjectEnvironment,
        function: &str,
        population: filament_exact::PopulationId,
        reference: filament_exact::ObjectReference,
    ) -> ExecutionRequest<'a> {
        ExecutionRequest {
            source: SourceIdentity::new("filament-driver-test", "object-context"),
            package_name: "object-context",
            path: "object-context.fsl",
            bytes: fixture.source.as_bytes(),
            packages: &fixture.packages,
            dependencies: &NO_DEPENDENCIES,
            limits: SpineLimits::default(),
            call: Call {
                function: function.to_owned(),
                arguments: vec![
                    CallArgument {
                        parameter: "p".to_owned(),
                        value: Value::Population(population),
                    },
                    CallArgument {
                        parameter: "r".to_owned(),
                        value: Value::Reference(reference),
                    },
                ],
                wire_arguments: Vec::new(),
                canonical_values: false,
                snapshot: None,
                accounting: value_limits(),
                storage: Default::default(),
                supplied: Default::default(),
                backend: Default::default(),
                clocks: Default::default(),
                live_occurrences: fsl_replay_spine::spine::DEFAULT_LIVE_OCCURRENCES,
            },
            integer_division: None,
            object_environment: environment,
            cancel: Cancel::new(),
            engine: ExecutionEngine::Interpreter,
        }
    }

    fn direct_document(request: &ExecutionRequest<'_>) -> OutcomeDocument {
        let mut run_request = fsl_replay_spine::spine::RunRequest::new(
            fsl_replay_spine::spine::compile::CompileUnit {
                source: request.source.clone(),
                package_name: request.package_name.to_owned(),
                path: request.path,
                bytes: request.bytes,
            },
            request.packages,
            request.dependencies,
            request.limits,
            &request.call,
            request.object_environment,
            &request.cancel,
        );
        run_request.integer_division = request.integer_division;
        let mut outcome =
            fsl_replay_engine::spine::run(run_request).map(|execution| execution.outcome);
        document_for_run(request, &mut outcome)
    }

    fn document_for_run(
        request: &ExecutionRequest<'_>,
        outcome: &mut Result<CallOutcome, Box<RunRefusal>>,
    ) -> OutcomeDocument {
        let mut output_admission = fsl_foundation::budget::OutputAdmission::new(
            fsl_foundation::budget::OutputAdmissionLimits {
                projected_nodes: request.limits.package.projected_nodes,
            },
        );
        let bounds = filament_exact::Bounds::new(request.call.accounting, request.cancel.clone());
        let storage = filament_exact::StorageBudget::new(
            filament_exact::StorageClass::Workspace,
            request.call.storage.builder_bytes,
        );
        let wire_limits = fsl_foundation::identity_text::WireLimits::new(&bounds, &storage);
        OutcomeDocument::from_run(outcome, Some((&mut output_admission, &wire_limits)))
            .expect("FSL projects the direct test run within its caller-owned output budget")
    }

    /// Trace: FR-004-AC-1, the run and the projection share the request's one
    /// cancellation handle and storage grant through the route root.
    #[test]
    fn run_and_projection_share_the_request_owner() {
        let mut request = request(ExecutionEngine::default(), SpineLimits::default());
        request.call.storage.builder_bytes = 123_456;
        let cancel = request.cancel.clone();
        let result = super::execute_using(request, |run_request, exec| {
            assert_eq!(exec.storage().budget().bound(), 123_456);
            assert_eq!(exec.storage().setting(), "storage.builder_bytes");
            assert!(!exec.bounds().cancel().poll());
            cancel.cancel(CancelCause::Requested);
            assert!(
                exec.bounds().cancel().poll(),
                "the route root carries the request's own handle"
            );
            fsl_replay_spine::spine::run_with_exec::<fsl_package_write::UseEmissionBudget>(
                run_request,
                exec,
            )
        });
        assert!(
            matches!(result, Err(ExecutionFailure::Run { .. })),
            "a cancelled request is a typed run refusal with its document"
        );
    }

    /// Trace: FR-004-AC-10, the diagnostic stop is an incomplete outcome that
    /// carries the step, repeats at the same step and never fires past the end.
    #[test]
    fn stopping_at_step_reports_a_reproducible_incomplete_record() {
        use std::num::NonZeroU64;

        let stop = |step: u64| {
            let request = request(ExecutionEngine::default(), SpineLimits::default());
            let cancel = request.cancel.clone();
            let result = super::execute_stopping_at_step(
                request,
                filament_eval::StopAtStep {
                    step: NonZeroU64::new(step).expect("steps are numbered from 1"),
                    cause: CancelCause::Requested,
                },
            )
            .expect("an injected stop is an incomplete outcome");
            assert!(!cancel.poll(), "injection leaves the caller's handle alone");
            result
        };
        let first = stop(1);
        let CallOutcome::Incomplete(incomplete) = &first.outcome else {
            panic!("step 1 stops the run: {:?}", first.outcome);
        };
        assert_eq!(incomplete.stop.steps, Some(1));
        assert_eq!(incomplete.stop.position, None);
        let CallOutcome::Incomplete(again) = stop(1).outcome else {
            panic!("the same step stops again");
        };
        assert_eq!(again.stop, incomplete.stop);
        assert!(matches!(
            stop(u64::MAX).outcome,
            CallOutcome::Completed(CallValue::Boolean(true))
        ));
    }

    /// Trace: FR-004-AC-1, default interpreter result is returned unchanged.
    #[test]
    fn interpreter_runs_the_selected_function() {
        let result = execute(request(ExecutionEngine::default(), SpineLimits::default()))
            .expect("interpreter runs");
        assert!(matches!(
            result.outcome,
            CallOutcome::Completed(CallValue::Boolean(true))
        ));
    }

    #[test]
    fn execute_result_uses_fsl_outcome_document_serializer() {
        let request = request(ExecutionEngine::default(), SpineLimits::default());
        let mut run_request = fsl_replay_spine::spine::RunRequest::new(
            fsl_replay_spine::spine::compile::CompileUnit {
                source: request.source.clone(),
                package_name: request.package_name.to_owned(),
                path: request.path,
                bytes: request.bytes,
            },
            request.packages,
            request.dependencies,
            request.limits,
            &request.call,
            request.object_environment,
            &request.cancel,
        );
        run_request.integer_division = request.integer_division;
        let mut expected_run =
            fsl_replay_engine::spine::run(run_request).map(|execution| execution.outcome);
        let expected_document = document_for_run(&request, &mut expected_run);
        let result = execute(request).expect("interpreter runs");
        assert_eq!(
            result.outcome_bytes().expect("FSL encodes outcome"),
            outcome_document_bytes(&expected_document).expect("FSL encodes direct run document")
        );
        assert_eq!(result.document.category(), Category::Success);
    }

    /// Trace: FR-004-AC-5, TC-011. The public caller's non-empty
    /// unresolved-reference policy reaches FSL unchanged.
    #[test]
    fn caller_object_environment_is_forwarded_unchanged() {
        let objects = ObjectEnvironment::default().with_unresolved_references();
        assert!(objects.references_are_unresolved());
        let mut request = request(ExecutionEngine::Interpreter, SpineLimits::default());
        request.object_environment = &objects;

        let mut run_request = fsl_replay_spine::spine::RunRequest::new(
            fsl_replay_spine::spine::compile::CompileUnit {
                source: request.source.clone(),
                package_name: request.package_name.to_owned(),
                path: request.path,
                bytes: request.bytes,
            },
            request.packages,
            request.dependencies,
            request.limits,
            &request.call,
            &objects,
            &request.cancel,
        );
        run_request.integer_division = request.integer_division;
        let mut expected =
            fsl_replay_engine::spine::run(run_request).map(|execution| execution.outcome);
        let expected_document = document_for_run(&request, &mut expected);
        let actual = execute(request).expect("the public driver run completes");
        let expected_bytes = outcome_document_bytes(&expected_document)
            .expect("FSL serializes the direct run result");
        assert_eq!(
            actual
                .outcome_bytes()
                .expect("FSL serializes the driver result"),
            expected_bytes
        );
    }

    /// Trace: FR-004-AC-6, TC-011. The object member is admitted only by the
    /// caller's populated environment, and the driver agrees with direct FSL
    /// for both that environment and the otherwise identical empty context.
    #[test]
    fn caller_object_context_controls_lookup_result() {
        let fixture = object_context_fixture();
        let populated_request = model_request(
            &fixture,
            &fixture.populated,
            "query_present",
            fixture.population.clone(),
            fixture.reference.clone(),
        );
        let populated_expected = direct_document(&populated_request);
        let populated_result = execute(populated_request).expect("the populated lookup completes");
        assert!(matches!(
            &populated_result.outcome,
            CallOutcome::Completed(CallValue::Reference(reference)) if reference == &fixture.reference
        ));
        assert_eq!(
            populated_result
                .outcome_bytes()
                .expect("driver encodes the populated result"),
            outcome_document_bytes(&populated_expected)
                .expect("direct FSL encodes the populated result")
        );

        let empty_request = model_request(
            &fixture,
            &fixture.empty_context,
            "query_present",
            fixture.population.clone(),
            fixture.reference.clone(),
        );
        let empty_expected = direct_document(&empty_request);
        let empty_failure = execute(empty_request).expect_err("the empty context lacks g1");
        let ExecutionFailure::Run {
            refusal,
            document: empty_document,
        } = empty_failure
        else {
            panic!("the empty object context must preserve FSL's typed refusal");
        };
        assert!(matches!(
            refusal.as_ref(),
            RunRefusal::DanglingReference { position: 1 }
        ));
        let empty_bytes = outcome_document_bytes(&empty_document)
            .expect("driver encodes the empty-context refusal");
        assert_eq!(
            empty_bytes,
            outcome_document_bytes(&empty_expected)
                .expect("direct FSL encodes the empty-context refusal")
        );
        assert_ne!(
            outcome_document_bytes(&populated_expected)
                .expect("direct FSL encodes the populated result"),
            empty_bytes,
            "a caller-supplied object context changes the FSL result"
        );
    }

    /// Trace: FR-004-AC-7, TC-011. FSL defines this absent lookup as
    /// `Undefined`; the driver retains that outcome and its canonical document.
    #[test]
    fn absent_undefined_lookup_matches_direct_fsl() {
        let fixture = object_context_fixture();
        let request = model_request(
            &fixture,
            &fixture.empty_population_env,
            "query_absent",
            fixture.empty_population_id.clone(),
            fixture.reference.clone(),
        );
        let expected = direct_document(&request);
        let actual = execute(request).expect("the absent undefined lookup is an outcome");
        assert!(matches!(
            actual.outcome,
            CallOutcome::Undefined {
                reason: "absent-key",
                ..
            }
        ));
        assert_eq!(
            actual
                .outcome_bytes()
                .expect("driver encodes FSL's undefined outcome"),
            outcome_document_bytes(&expected).expect("direct FSL encodes its undefined outcome")
        );
    }

    /// Trace: FR-004-AC-8, TC-011. A caller population identity not present in
    /// its environment keeps the exact typed FSL refusal and document.
    #[test]
    fn unresolved_population_identity_matches_direct_fsl_refusal() {
        let fixture = object_context_fixture();
        let environment = ObjectEnvironment::default();
        let request = model_request(
            &fixture,
            &environment,
            "query_present",
            fixture.empty_population_id.clone(),
            fixture.reference.clone(),
        );
        let expected = direct_document(&request);
        let failure = execute(request).expect_err("the population identity is not admitted");
        assert_eq!(failure.category(), Category::Refusal);
        let ExecutionFailure::Run { refusal, document } = failure else {
            panic!("the driver must preserve FSL's typed population refusal");
        };
        assert!(matches!(
            refusal.as_ref(),
            RunRefusal::WrongValueKind { position: 0 }
        ));
        assert_eq!(
            outcome_document_bytes(&document).expect("driver encodes FSL's population refusal"),
            outcome_document_bytes(&expected).expect("direct FSL encodes its population refusal")
        );
    }

    /// Trace: FR-004-AC-3, unavailable engines are unsupported before work.
    #[test]
    fn unavailable_engines_refuse_without_substitution() {
        for engine in [ExecutionEngine::Aot, ExecutionEngine::Jit] {
            let failure =
                execute(request(engine, SpineLimits::default())).expect_err("engine is not linked");
            assert_eq!(failure.category(), Category::Unsupported);
            let document = failure.into_document();
            assert_eq!(document.category(), Category::Unsupported);
            assert_eq!(document.category().exit_code(), 21);
            let json: serde_json::Value = serde_json::from_slice(
                &outcome_document_bytes(&document).expect("FSL encodes unsupported engine"),
            )
            .expect("valid JSON document");
            assert_eq!(json["diagnostics"][0]["code"], "unimplemented_capability");
            assert!(json["diagnostics"][0]["message"]
                .as_str()
                .expect("diagnostic message")
                .contains(engine.as_str()));
        }
    }

    /// Trace: FR-004-AC-4, the linked interpreter preserves FSL's exact preparation refusal.
    #[test]
    fn selected_interpreter_preparation_refusal_matches_direct_fsl_run() {
        let mut request = request(ExecutionEngine::Interpreter, SpineLimits::default());
        let mut source = request.limits.source;
        source.source_bytes = 1;
        request.limits.source = source;

        let mut run_request = fsl_replay_spine::spine::RunRequest::new(
            fsl_replay_spine::spine::compile::CompileUnit {
                source: request.source.clone(),
                package_name: request.package_name.to_owned(),
                path: request.path,
                bytes: request.bytes,
            },
            request.packages,
            request.dependencies,
            request.limits,
            &request.call,
            request.object_environment,
            &request.cancel,
        );
        run_request.integer_division = request.integer_division;
        let mut expected =
            fsl_replay_engine::spine::run(run_request).map(|execution| execution.outcome);
        let expected_document = document_for_run(&request, &mut expected);
        let failure = execute(request).expect_err("selected interpreter returns its refusal");
        let ExecutionFailure::Run {
            refusal: actual,
            document,
        } = failure
        else {
            panic!("the driver must preserve the FSL preparation refusal");
        };
        assert_eq!(
            format!("{actual:?}"),
            format!("{:?}", expected.unwrap_err())
        );
        assert_eq!(
            outcome_document_bytes(&document).unwrap(),
            outcome_document_bytes(&expected_document).unwrap()
        );
    }

    /// Trace: FR-004-AC-4, caller cancellation and its FSL document pass through unchanged.
    #[test]
    fn pre_cancelled_caller_handle_preserves_fsl_refusal_and_document() {
        let request = request(ExecutionEngine::Interpreter, SpineLimits::default());
        request.cancel.cancel(CancelCause::Requested);

        let mut run_request = fsl_replay_spine::spine::RunRequest::new(
            fsl_replay_spine::spine::compile::CompileUnit {
                source: request.source.clone(),
                package_name: request.package_name.to_owned(),
                path: request.path,
                bytes: request.bytes,
            },
            request.packages,
            request.dependencies,
            request.limits,
            &request.call,
            request.object_environment,
            &request.cancel,
        );
        run_request.integer_division = request.integer_division;
        let mut expected_run =
            fsl_replay_engine::spine::run(run_request).map(|execution| execution.outcome);
        let expected_document = document_for_run(&request, &mut expected_run);
        let expected_refusal = expected_run.expect_err("FSL observes the caller's cancellation");
        assert!(matches!(
            expected_refusal.as_ref(),
            RunRefusal::Cancelled(CancelCause::Requested)
        ));

        let failure = execute(request).expect_err("the same caller handle stops execution");
        assert_eq!(failure.category(), Category::Incomplete);
        let ExecutionFailure::Run { refusal, document } = failure else {
            panic!("execute must preserve FSL's cancellation refusal");
        };
        assert!(matches!(
            refusal.as_ref(),
            RunRefusal::Cancelled(CancelCause::Requested)
        ));
        assert_eq!(format!("{refusal:?}"), format!("{expected_refusal:?}"));
        let expected_bytes =
            outcome_document_bytes(&expected_document).expect("FSL encodes cancellation");
        assert_eq!(
            outcome_document_bytes(&document).expect("driver returns FSL document"),
            expected_bytes
        );

        let failure = ExecutionFailure::Run { refusal, document };
        assert_eq!(
            outcome_document_bytes(&failure.into_document()).expect("failure returns FSL document"),
            expected_bytes
        );
    }

    /// Trace: FR-003-AC-3, the driver wrapper preserves FSL limit metadata.
    #[test]
    fn caller_source_limit_preserves_configured_bound_and_field() {
        let mut limits = SpineLimits::default();
        let mut source = limits.source;
        source.source_bytes = 1;
        limits.source = source;
        let failure = execute(request(ExecutionEngine::Interpreter, limits))
            .expect_err("one byte source limit refuses");
        let ExecutionFailure::Run { refusal, .. } = failure else {
            panic!("the selected engine must preserve FSL's typed limit error");
        };
        let RunRefusal::Compile(compile) = *refusal else {
            panic!("a source-byte ceiling is a compile-stage limit");
        };
        let CompileRefusal::Limit(limit) = *compile else {
            panic!("the driver must not remap the FSL limit variant");
        };
        assert_eq!(limit.configured_bound(), 1);
        assert_eq!(limit.setting(), Setting::S1InputBytes);
        assert!(limit.actual() > u128::from(limit.configured_bound()));
    }

    /// Trace: FR-003-AC-3, FSL's stage-limit category reaches the caller unchanged.
    #[test]
    fn fsl_stage_limit_refusal_uses_incomplete_category() {
        let mut limits = SpineLimits::default();
        let mut source = limits.source;
        source.source_bytes = 1;
        limits.source = source;
        let failure = execute(request(ExecutionEngine::Interpreter, limits))
            .expect_err("one byte source limit refuses");
        assert_eq!(failure.category(), Category::Incomplete);
        assert_eq!(failure.category().exit_code(), 22);
    }
}
