// SPDX-License-Identifier: AGPL-3.0-or-later

use std::fs::File;

use super::*;
use crate::provider_config::ProviderArguments;

#[implements(
    "FR-004-AC-1",
    "FR-004-AC-3",
    "FR-004-AC-11",
    "FR-004-AC-12",
    "FR-004-AC-13"
)]
pub(super) fn run(options: RunOptions) -> CommandResult {
    // Signal handling comes first so one handle serves preflight, providers
    // and the request: FSL requires the run to inherit the preflight handle.
    match crate::signals::run_local(|signals| {
        let cancel = crate::signals::execution_cancel(&signals);
        let _session = signals.activate_reporting(cancel.as_ref().clone());
        run_in_session(options, &signals, cancel.as_ref())
    }) {
        Ok(result) => result,
        Err(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("could not initialize process signal handling: {error}"),
        ),
    }
}

fn run_in_session(
    options: RunOptions,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
) -> CommandResult {
    use fsl_replay::ExecutionBackendChoice;

    let accepted = run_setting_names(options.engine);
    for (name, _) in options.limits.values() {
        if !accepted.contains(&name.name()) {
            let error = filament_driver::LimitError::OperationUnavailable {
                setting: *name,
                operation: "run",
            };
            return CommandResult::input_refusal(Operation::Execute, error.message_for("run"));
        }
    }
    let backend = match options.engine {
        ExecutionEngine::Interpreter => ExecutionBackendChoice::Interpreter,
        ExecutionEngine::Aot => ExecutionBackendChoice::Aot,
        ExecutionEngine::Jit => ExecutionBackendChoice::Jit,
    };
    // Resolve the engine and admit its route before provider or clock I/O.
    let selected =
        match command::preflight_execution(backend, &options.path, options.intake_limits, cancel) {
            Ok(selected) => selected,
            Err(error) => return run_result(Err(error), options.observe_routes),
        };
    let config = match load_provider_config(&options.providers, Operation::Execute) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let clocks = match options
        .clocks
        .as_deref()
        .map(|path| {
            crate::clocks::read(
                path,
                options.intake_limits.request_bytes,
                Some(options::REQUEST_BYTES),
            )
        })
        .transpose()
    {
        Ok(clocks) => clocks,
        Err(refusal) => return clocks_refusal(Operation::Execute, refusal),
    };
    if options.providers.given() {
        return run_with_providers(options, config, clocks, &selected, signals, cancel);
    }
    let request_limits = request_override_maps(&options.limits);
    let mut negotiation = match filament_driver::AnalyzeNegotiation::fsl() {
        Ok(negotiation) => negotiation,
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize FSL engine negotiation: {error:?}"),
            );
        }
    };
    let engines = match filament_driver::run_engines(Vec::new()) {
        Ok(engines) => engines,
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize FSL engines: {error:?}"),
            );
        }
    };
    let request = plain_run_request(
        &options,
        &mut negotiation,
        clocks.as_deref(),
        &request_limits,
        engines,
    );
    run_result(
        run_selected(request, &selected, cancel),
        options.observe_routes,
    )
}

/// Run with the one caller-owned cancellation handle from intake onward.
#[implements("FR-004-AC-11", "FR-004-AC-13")]
fn run_selected<'a>(
    mut request: command::RunRequest<'a>,
    selected: &'a command::LinkedExecution<'_>,
    cancel: &'a Cancel,
) -> Result<command::RunResult, Box<command::RunError>> {
    request.execution = Some(selected.execution());
    request.cancel = Some(cancel);
    command::run(&mut request)
}

/// Retain the coordinator's outcome, native value, exit category and sources.
#[implements("FR-002-AC-3", "FR-002-AC-42")]
fn run_result(
    result: Result<command::RunResult, Box<command::RunError>>,
    observe_routes: bool,
) -> CommandResult {
    match result {
        Ok(result) => {
            if observe_routes {
                write_command_route("run", result.value.route_evidence());
            }
            let sources = fsl_command::render_sources(result.sources());
            if result.value.as_value()["format"] == WireFormat::MonitorRun.as_str() {
                let category = result
                    .outcome
                    .as_ref()
                    .map(OutcomeDocument::category)
                    .filter(|category| category.exit_code() == result.exit_code);
                let document = result.value.as_value().clone();
                return match category {
                    Some(category) => native_result_with_category(document, category),
                    None => native_result(document, result.exit_code),
                }
                .with_sources(sources);
            }
            match result.outcome {
                Some(document) => CommandResult::document(document).with_sources(sources),
                None => native_result(result.value.as_value().clone(), result.exit_code)
                    .with_sources(sources),
            }
        }
        Err(error) => {
            let sources = fsl_command::render_sources(error.sources());
            CommandResult::document(error.outcome_document()).with_sources(sources)
        }
    }
}

/// `check --fences ... --output <file>`, after the check succeeded: have FSL write the checked
/// package a later `fsl run` reads through `program.inventory.package`. Only FSL's
/// argument-document form of the command writes it. The paths are made absolute because FSL
/// resolves them against the document's own directory, which is the system temporary directory.
/// Returns the refusal to answer with when the file was not written.
#[implements("FR-002-AC-34")]
pub(super) fn write_fence_package(
    root: &str,
    alias: &str,
    module_roots: &[&str],
    artifacts: &[&str],
    output: &str,
) -> Option<CommandResult> {
    let request = match fence_package_request(root, alias, module_roots, artifacts, output) {
        Ok(request) => request,
        Err(error) => {
            return Some(CommandResult::failure(
                Category::InternalFailure,
                format!("could not write the check request: {error}"),
            ));
        }
    };
    let mut negotiation = match filament_driver::AnalyzeNegotiation::fsl() {
        Ok(negotiation) => negotiation,
        Err(error) => {
            return Some(CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize FSL engine negotiation: {error:?}"),
            ));
        }
    };
    let result = command::run(&mut command::RunRequest::new(
        request.path(),
        &mut negotiation,
    ));
    match result {
        Ok(written) if written.exit_code == 0 => None,
        refused => Some(run_result(refused, false)),
    }
}

/// The argument document for [`write_fence_package`], removed when dropped.
fn fence_package_request(
    root: &str,
    alias: &str,
    module_roots: &[&str],
    artifacts: &[&str],
    output: &str,
) -> std::io::Result<tempfile::NamedTempFile> {
    let working = std::env::current_dir()?;
    let absolute = |path: &str| {
        working
            .join(path)
            .into_os_string()
            .into_string()
            .map_err(|_| std::io::Error::other("the working directory is not UTF-8"))
    };
    let mut argv = vec![
        "check".to_owned(),
        "--fences".to_owned(),
        "--root".to_owned(),
        absolute(root)?,
        "--alias".to_owned(),
        alias.to_owned(),
        "--output".to_owned(),
        absolute(output)?,
    ];
    for module in module_roots {
        argv.push("--module-root".to_owned());
        argv.push(absolute(module)?);
    }
    argv.push("--".to_owned());
    argv.extend(artifacts.iter().map(|artifact| (*artifact).to_owned()));
    let request = tempfile::NamedTempFile::new()?;
    std::fs::write(
        request.path(),
        serde_json::json!({ "argv": argv }).to_string(),
    )?;
    Ok(request)
}

/// Run FSL's checked-package exporter, emit its outcome, and write target
/// text only after the request assembled successfully.
#[implements("FR-002-AC-3", "FR-027-AC-1", "FR-004-AC-13")]
pub(super) fn export(options: &ExportOptions, format: OutputFormat) -> CommandResult {
    let mut limits = SpineLimits::default();
    if let Err(error) = apply_export_limits(&options.limits, &mut limits) {
        return CommandResult::input_refusal(Operation::Export, error);
    }
    let request_limits = request_override_maps(&options.limits);
    let overrides = command::RequestOverrides {
        output: options.output.as_deref(),
        limits: (!request_limits.is_empty()).then_some(&request_limits),
        ..command::RequestOverrides::default()
    };
    let mut negotiation = match filament_driver::AnalyzeNegotiation::fsl() {
        Ok(negotiation) => negotiation,
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize FSL engine negotiation: {error:?}"),
            );
        }
    };
    let ran = crate::signals::run_local(|signals| {
        let cancel = Cancel::new();
        let _session = signals.activate_reporting(cancel.clone());
        run_export_request(
            &options.request,
            &mut negotiation,
            RunLimits::default(),
            overrides,
            options.selection,
            &cancel,
        )
    });
    let runner = match ran {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            let hint = export_example_hint(&error.cause);
            let sources = fsl_command::render_sources(error.sources());
            let refusal = CommandResult::document(error.outcome_document()).with_sources(sources);
            let refusal = with_format(refusal, format);
            return match hint {
                Some(hint) if format == OutputFormat::Text => with_hint_line(refusal, hint),
                _ => refusal,
            };
        }
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    let Some(document) = runner.outcome else {
        return CommandResult::failure(
            Category::InternalFailure,
            "FSL returned an export result without its outcome document",
        );
    };
    with_format(CommandResult::document(document), format)
}

#[implements("FR-002-AC-44")]
pub(super) fn run_export_request(
    path: &Path,
    negotiation: &mut filament_driver::AnalyzeNegotiation,
    limits: RunLimits,
    overrides: command::RequestOverrides<'_>,
    selection: command::ExportSelection,
    cancel: &Cancel,
) -> Result<command::RunResult, Box<command::RunError>> {
    let mut request = command::RunRequest::new(path, negotiation);
    request.limits = limits;
    request.overrides = overrides;
    request.export = Some(selection);
    request.cancel = Some(cancel);
    command::run(&mut request)
}

/// The text-mode hint of an export refusal for a missing `export` or
/// `export_evidence` member (FR-028-AC-7), derived from FSL's typed
/// `missing` entries and never from message text.
fn export_example_hint(cause: &command::RunCause) -> Option<&'static str> {
    let command::RunCause::MissingMembers { missing, .. } = cause else {
        return None;
    };
    let names = |pointer: &str| missing.iter().any(|entry| entry == pointer);
    if names("/request/export") {
        Some("run 'fsl export --example' to print a valid request")
    } else if names("/request/export_evidence") {
        Some("run 'fsl export --example-evidence' to print a valid request")
    } else {
        None
    }
}

/// `result`'s text output followed by one `hint: ` line of its own.
fn with_hint_line(mut result: CommandResult, hint: &str) -> CommandResult {
    if let Some(text) = result.text_output.as_mut() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("hint: ");
        text.push_str(hint);
        text.push('\n');
    }
    result
}

/// Compile a request through its owner and retain the actual package outcome.
#[implements("FR-002-AC-3")]
pub(super) fn compile(options: CompileOptions, format: OutputFormat) -> CommandResult {
    let clocks = match options
        .clocks
        .as_deref()
        .map(|path| crate::clocks::read(path, RunLimits::default().request_bytes, None))
        .transpose()
    {
        Ok(clocks) => clocks,
        Err(refusal) => return clocks_refusal(Operation::Package, refusal),
    };
    let mut limits = SpineLimits::default();
    if let Err(error) = apply_frontend_limits(&options.limits, &mut limits, "compile") {
        return CommandResult::input_refusal(Operation::Package, error);
    }
    let request_limits = request_override_maps(&options.limits);
    let overrides = command::RequestOverrides {
        clocks: clocks.as_deref(),
        output: options.output.as_deref(),
        limits: (!request_limits.is_empty()).then_some(&request_limits),
    };
    let mut request = command::CompileRequest::new(&options.path);
    request.overrides = overrides;
    match command::compile(&request) {
        Ok(outcome) => with_text_header(
            CommandResult::from_borrowed_document(
                outcome.document(),
                fsl_command::render_sources(outcome.sources()),
                format,
            ),
            "package",
            Verb::Compile.name(),
        ),
        Err(error) if matches!(error.cause, command::RunCause::EmptyCompileProgram) => {
            let code = Code::InvalidPackage;
            CommandResult::document(
                OutcomeDocument::new(Operation::Package, None, code.category()).with_diagnostics(
                    vec![OutcomeDiagnostic::new(
                        Some("invalid-value"),
                        code.as_str(),
                        None,
                        error.to_string(),
                    )],
                ),
            )
        }
        Err(error) => CommandResult::document(error.outcome_document()),
    }
}

/// Check one source through FSL's typed front-end and serialize its S4 outcome.
pub(super) fn check_source(options: CheckOptions, format: OutputFormat) -> CommandResult {
    // FSL FR-767: an unknown law refuses before any source, model or
    // library file is read.
    let integer_division = match options
        .integer_division
        .as_deref()
        .map(|law| admit_integer_division_law(law, options::INTEGER_DIVISION))
        .transpose()
    {
        Ok(law) => law,
        Err(refusal) => return *refusal,
    };
    let mut limits = SpineLimits::default();
    if let Err(error) = apply_frontend_limits(&options.limits, &mut limits, "check") {
        return CommandResult::input_refusal(Operation::Check, error);
    }
    let extensions = match options
        .extensions
        .as_deref()
        .map(extension_set::read)
        .transpose()
    {
        Ok(entries) => entries.unwrap_or_default(),
        Err(refusal) => return set_refusal(Operation::Check, refusal),
    };
    if options.markdown {
        return check_markdown_source(options, limits, integer_division, &extensions);
    }
    let bytes = match read_source(&options.path, limits.source.source_bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("could not read source {}: {error}", options.path);
            return CommandResult::catalog_failure_for(Operation::Check, Code::IoError, message);
        }
    };
    #[cfg(all(feature = "tc018-test-adapter", debug_assertions))]
    {
        let source = options
            .source_identity
            .clone()
            .unwrap_or_else(|| SourceIdentity::new("filament", &options.path));
        tc018_record_check_request(&options, &source, &bytes, limits);
    }
    drop(bytes);
    // FSL reads the model, library and extension files itself and refuses an
    // identity the unit does not select (FSL FR-866).
    let inputs = command::CheckInputs {
        models: options.model,
        libraries: options.libraries,
        limits,
        deadline_ms: command::CheckInputs::default().deadline_ms,
        dependent_bytes: options.dependent_bytes,
        integer_division,
        extensions,
    };
    check_result(
        &command::check_outcome(Path::new(&options.path), &inputs),
        format,
    )
}

/// Check each native fence in an explicitly named Markdown document (FR-662).
#[implements("FR-002-AC-36")]
fn check_markdown_source(
    options: CheckOptions,
    limits: SpineLimits,
    integer_division: Option<filament_checked::integer_division::AdmittedIntegerDivision>,
    extensions: &[command::CheckExtensionInput],
) -> CommandResult {
    if !options.model.is_empty() || !options.libraries.is_empty() {
        return CommandResult::input_refusal(
            Operation::Check,
            format!(
                "{} and {} are not supported with {}",
                options::MODEL,
                options::LIBRARY,
                options::MARKDOWN
            ),
        );
    }
    let bytes = match read_source(&options.path, limits.source.source_bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("could not read source {}: {error}", options.path);
            return CommandResult::catalog_failure_for(Operation::Check, Code::IoError, message);
        }
    };
    let identity = options
        .source_identity
        .unwrap_or_else(|| SourceIdentity::new("filament", &options.path));
    let original = match Source::read_typed(
        identity,
        options.path.clone(),
        &bytes,
        limits.source.source_bytes,
    ) {
        Ok(source) => source,
        Err(refusal) => {
            let diagnostic =
                fsl_cst::diagnostic::source_refusal(*refusal, limits.source.source_bytes);
            return CommandResult::document(
                OutcomeDocument::new(Operation::Check, None, diagnostic.code.category())
                    .with_diagnostics(vec![fsl_replay_spine::spine::from_source_diagnostic(
                        &diagnostic,
                    )]),
            );
        }
    };
    let packages = fsl_model_intake::ModelPackageInput::new();
    let dependencies = DependencyInput::default();
    let cancel = Cancel::new();
    let catalog = if extensions.is_empty() {
        None
    } else {
        match extension_set::catalog(extensions) {
            Ok(catalog) => Some(catalog),
            Err(refusal) => return set_refusal(Operation::Check, refusal),
        }
    };
    let request = NativeFenceRequest {
        original: &original,
        packages: &packages,
        dependencies: &dependencies,
        extensions: catalog.as_ref().map(|catalog| ProfileCatalogInput {
            catalog,
            limits: ResolvedPackageLimits::default(),
        }),
        integer_division: integer_division.as_ref(),
    };
    let bounds = filament_exact::Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        cancel.clone(),
    );
    let storage = filament_exact::StorageBudget::new(
        filament_exact::StorageClass::Workspace,
        Setting::StorageBuilderBytes
            .default_bound()
            .expect("FSL publishes a default builder-storage bound"),
    );
    let context =
        fsl_analyze::analyze::document::EvalContext::route_root_with_owner(&bounds, storage);
    match check_native_fences::<fsl_package_write::UseEmissionBudget>(
        &request,
        CheckLimits {
            spine: limits,
            ..CheckLimits::default()
        },
        &context,
    ) {
        Ok(report) => CommandResult::document(OutcomeDocument::from_native_fences(report.value())),
        Err(failure) => {
            CommandResult::document(OutcomeDocument::from_native_fence_failure(&failure))
        }
    }
}

/// The check result with the sources the check admitted.
fn check_result(outcome: &command::CheckOutcome, format: OutputFormat) -> CommandResult {
    CommandResult::from_borrowed_document(
        outcome.document(),
        fsl_command::render_sources(outcome.sources()),
        format,
    )
}

/// Observe the TC-018 refused-range selection at the typed check boundary.
/// The normal FSL parse/check outcome supplies the result; argv parsing,
/// source reading, serialization and exit mapping remain the production paths.
#[cfg(all(feature = "tc018-test-adapter", debug_assertions))]
fn tc018_record_check_request(
    options: &CheckOptions,
    source: &SourceIdentity,
    bytes: &[u8],
    limits: SpineLimits,
) {
    if std::env::var_os("TC018_CASE").as_deref() != Some(std::ffi::OsStr::new("refused-range")) {
        return;
    }

    if let Some(observation_path) = std::env::var_os("TC018_REQUEST_PATH") {
        let profile = bytes
            .split(|byte| *byte == b'\n')
            .find(|line| line.starts_with(b"profile "))
            .map(String::from_utf8_lossy);
        let observation = serde_json::json!({
            "case": "refused-range",
            "source_identity": source,
            "path": options.path,
            "profile": profile.map(|line| line.into_owned()),
            "limits": format!("{limits:?}"),
            "source_bytes": bytes,
        });
        if let Ok(encoded) = serde_json::to_vec(&observation) {
            let _ = std::fs::write(observation_path, encoded);
        }
    }
}

/// Refuse an invalid logical label before opening its physical source path.
pub(super) fn source_preflight(
    options: &SourceOptions,
    operation: Operation,
    byte_limit: usize,
) -> Option<CommandResult> {
    let label = options.source.first_blank_label()?;
    let diagnostic = fsl_cst::diagnostic::source_refusal(
        SourceReadRefusal {
            cause: SourceReadCause::BlankLabel { label },
            error: SourceReadError {
                source: options.source.clone(),
                path: options.path.to_string_lossy().into_owned(),
                region: None,
                message: format!("source {} label must not be blank", label.as_str()),
            },
        },
        byte_limit,
    );
    let refusal = CompileRefusal::Source(diagnostic);
    Some(CommandResult::document(
        OutcomeDocument::new(
            operation,
            Some(refusal.stage().into()),
            refusal.code().category(),
        )
        .with_diagnostics(vec![OutcomeDiagnostic::from_compile_refusal(&refusal)]),
    ))
}

/// The refusal of an `--extensions` set document or a definition it names.
fn set_refusal(operation: Operation, refusal: extension_set::SetRefusal) -> CommandResult {
    CommandResult::catalog_failure_for(operation, refusal.code, refusal.message)
}

/// Parse one source through FSL and serialize its typed parse outcome.
pub(super) fn parse_source(options: SourceOptions) -> CommandResult {
    let mut limits = SpineLimits::default();
    if let Err(error) = apply_frontend_limits(&options.limits, &mut limits.source, "parse") {
        return CommandResult::input_refusal(Operation::Parse, error);
    }
    let catalog = match options
        .extensions
        .as_deref()
        .map(|path| extension_set::read(path).and_then(|entries| extension_set::catalog(&entries)))
        .transpose()
    {
        Ok(catalog) => catalog,
        Err(refusal) => return set_refusal(Operation::Parse, refusal),
    };
    if let Some(refusal) = source_preflight(&options, Operation::Parse, limits.source.source_bytes)
    {
        return refusal;
    }
    let bytes = match read_source(&options.path, limits.source.source_bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("could not read source {}: {error}", options.path.display());
            return CommandResult::catalog_failure_for(Operation::Parse, Code::IoError, message);
        }
    };
    let source = options.source;
    let display_path = options.path.to_string_lossy();
    let request = ParseRequest {
        source: &source,
        path: &display_path,
        bytes: &bytes,
    };
    let cancel = Cancel::new();
    let result = match &catalog {
        Some(catalog) => parse_selecting_extensions(
            &request,
            ProfileCatalogInput {
                catalog,
                limits: ResolvedPackageLimits::default(),
            },
            limits.source,
            &cancel,
        ),
        None => parse(&request, limits.source, &cancel),
    };
    CommandResult::document(OutcomeDocument::from_parse(&result))
}

/// Format one parsed source through FSL and retain its typed outcome.
pub(super) fn format_source(options: SourceOptions) -> CommandResult {
    let mut limits = fsl_cst::SyntaxLimits::default();
    let mut format_limits = FormatLimits::default();
    if let Err(error) = options
        .limits
        .apply_to_setting_group(&mut [&mut limits, &mut format_limits], "format")
    {
        return CommandResult::input_refusal(Operation::Format, error.to_string());
    }
    let bytes = match read_source(&options.path, limits.source_bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("could not read source {}: {error}", options.path.display());
            return CommandResult::catalog_failure_for(Operation::Format, Code::IoError, message);
        }
    };
    let source = options.source;
    let display_path = options.path.to_string_lossy();
    let cancel = Cancel::new();
    let result = fsl_cst::parse_with_cancel(
        &fsl_cst::ParserContext::new(),
        source,
        display_path.as_ref(),
        &bytes,
        limits,
        &cancel,
    )
    .map_err(FormatRefusal::DiagnosedSource)
    .and_then(|parsed| format_with_limits(&parsed, format_limits).map(Staged::new));
    let document = OutcomeDocument::from_format(&result);
    let text_output = result.ok().map(Staged::into_value);
    CommandResult::formatted(document, text_output)
}

/// Read at most one byte beyond the caller's source limit. Passing that
/// sentinel byte to FSL preserves its typed source-limit refusal while
/// keeping the CLI's input buffer bounded by the configured limit.
pub(super) fn read_source(path: impl AsRef<Path>, source_limit: usize) -> std::io::Result<Vec<u8>> {
    let read_limit = u64::try_from(source_limit)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    File::open(path)?.take(read_limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The operands of `fsl analyze`, `fsl prove` and `fsl replay`: one request file
/// (`native-analyze/1`, `native-prove/1` or `native-replay/1`), an optional
/// `--provider-config` file and the `--provider-limit` set. The request
/// document carries every analysis or replay setting (FSL FR-620, FR-862);
/// the provider configuration names the process providers registered beside
/// FSL's engines and the optional linked SMT provider (FSpec FR-561).
pub(super) struct RequestOptions {
    path: PathBuf,
    flow_report: bool,
    observe_routes: bool,
    providers: ProviderArguments,
    /// Each `--limit name=value` (FR-003).
    limits: LimitOverrides,
    /// Whether `prove` must settle only certified results (FR-002/FR-1052).
    require_certified: bool,
}

impl RequestOptions {
    #[implements("FSpec-FR-833-AC-14")]
    pub(super) fn from_scanned(verb: Verb, scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let mut providers = ProviderArguments::default();
        providers.take_all(scanned)?;
        let flow_report = scanned.value(options::FLOW_REPORT);
        let observe_routes = scanned.has(options::OBSERVE_ROUTES);
        if flow_report.is_some() && observe_routes {
            return Err(OptionRefusal::Usage(format!(
                "{} cannot be combined with {}",
                options::FLOW_REPORT,
                options::OBSERVE_ROUTES
            )));
        }
        if flow_report.is_some() && (providers.given() || scanned.has(options::LIMIT)) {
            return Err(OptionRefusal::Usage(format!(
                "{} cannot be combined with --provider-config, --provider-limit or --limit",
                options::FLOW_REPORT
            )));
        }
        let limit_operands = limit_operands(scanned)?;
        let limits = LimitOverrides::parse(&limit_operands).map_err(|error| {
            limit_usage_message(
                &error,
                verb.name(),
                &command_setting_names(&base_command_limits(verb)),
            )
        })?;
        let path = match (flow_report, scanned.positionals.as_slice()) {
            (Some(path), []) => path,
            (None, [path]) => path,
            _ => return Err(entry_usage(verb).into()),
        };
        Ok(Self {
            path: PathBuf::from(path),
            flow_report: scanned.has(options::FLOW_REPORT),
            observe_routes,
            providers,
            limits,
            require_certified: verb == Verb::Prove && scanned.has(options::REQUIRE_CERTIFIED),
        })
    }
}

#[cfg(target_os = "linux")]
pub(super) fn open_proof_in_worker(
    options: &RequestOptions,
    cancel: &Cancel,
    storage: &filament_exact::StorageBudget,
) -> Result<(CommandLimits, command::OpenedProve), Box<CommandResult>> {
    let caller = apply_command_limits(&options.limits, base_command_limits(Verb::Prove))
        .map_err(|message| Box::new(CommandResult::input_refusal(Operation::Prove, message)))?;
    let opened = command::OpenedProve::open(
        &options.path,
        RunLimits::default(),
        &caller,
        cancel,
        storage,
    )
    .map_err(|failure| Box::new(CommandResult::document(failure.outcome_document())))?;
    Ok((caller, opened))
}

#[cfg(target_os = "linux")]
#[allow(
    clippy::too_many_arguments,
    reason = "Retain the held request, worker account and private admission together."
)]
pub(super) fn prove_in_worker(
    opened: command::OpenedProve,
    caller: &CommandLimits,
    options: &RequestOptions,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
    storage: &filament_exact::StorageBudget,
    observe: &mut dyn FnMut(command::ProveAdmission<'_, '_>) -> Option<command::RecoveryCommitment>,
    recovery: command::RecoveryLimits,
    exec: &fsl_analyze::analyze::document::EvalContext<'_>,
) -> Result<Result<command::NativeProofTerminal, command::NativeProofError>, Box<CommandResult>> {
    let (config, config_storage) = match options.providers.config.as_deref() {
        None => (
            load_provider_config(&options.providers, Operation::Prove)?,
            None,
        ),
        Some(path) => match crate::provider_config::load_for_proof(path, cancel, storage) {
            Ok((config, storage)) => (config, Some(storage)),
            Err(crate::provider_config::ProviderConfigError::Stopped(stop)) => {
                return Err(Box::new(CommandResult::document(
                    OutcomeDocument::from_stopped(
                        Operation::Prove,
                        fsl_foundation::diagnostic::Stopped::Kernel(stop),
                    ),
                )));
            }
            Err(error) => {
                let mut refusal = provider_configuration_refusal(error);
                refusal.output = CommandOutput::ConfigurationPreflight;
                return Err(refusal);
            }
        },
    };
    enter_with_providers(
        config,
        &options.providers.limits,
        options.providers.memory_limit_requested(),
        signals,
        cancel,
        |negotiation, engines, provider_options, _cancel, _signals| {
            drop(config_storage);
            opened.settle_native_terminal(
                caller,
                negotiation,
                engines,
                provider_options,
                options.require_certified.then_some(true),
                observe,
                recovery,
                exec,
            )
        },
    )
    .map_err(|failure| Box::new(failure.into_result(Operation::Prove)))
}

/// The operands of `fsl generate`: an admitted native-generate/1 request,
/// the optional atomically published artifact directory, process-provider
/// configuration and caller stage limits.
pub(super) struct GenerateOptions {
    path: PathBuf,
    output: Option<PathBuf>,
    providers: ProviderArguments,
    limits: LimitOverrides,
}

impl GenerateOptions {
    pub(super) fn from_scanned(scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let mut providers = ProviderArguments::default();
        providers.take_all(scanned)?;
        let limit_operands = limit_operands(scanned)?;
        let limits = LimitOverrides::parse(&limit_operands).map_err(|error| {
            limit_usage_message(
                &error,
                "generate",
                &command_setting_names(&base_command_limits(Verb::Generate)),
            )
        })?;
        let [path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(Verb::Generate).into());
        };
        Ok(Self {
            path: PathBuf::from(path),
            output: scanned.value(options::OUTPUT).map(PathBuf::from),
            providers,
            limits,
        })
    }
}

/// The CLI result of a refused provider option: a usage refusal is the
/// verb's typed `invalid-request` document; a refused `--provider-limit`
/// is that document too, naming the option and argument (FSL FR-287; FR-006).
pub(super) fn option_refusal(operation: Operation, error: &OptionRefusal) -> CommandResult {
    match error {
        OptionRefusal::Usage(message) => CommandResult::input_refusal(operation, message),
        OptionRefusal::Quiet(message) => {
            CommandResult::failure(Code::InvalidRequest.category(), message)
        }
    }
}

/// Read the caller's FSpec FR-561 document, or the empty one when none is
/// named. A refusal exits 20 and its outcome, naming the file and the member,
/// goes to stdout in the selected mode (FSpec FR-561; FR-006).
pub(super) fn load_provider_config(
    arguments: &ProviderArguments,
    operation: Operation,
) -> Result<crate::provider_config::ProviderConfig, Box<CommandResult>> {
    let Some(path) = arguments.config.as_deref() else {
        return Ok(crate::provider_config::ProviderConfig {
            format: crate::provider_config::FORMAT.to_owned(),
            providers: Vec::new(),
            linked_smt: None,
        });
    };
    crate::provider_config::load(path, operation).map_err(provider_configuration_refusal)
}

fn provider_configuration_refusal(
    error: crate::provider_config::ProviderConfigError,
) -> Box<CommandResult> {
    let message = match error {
        crate::provider_config::ProviderConfigError::UnsupportedFormat { .. } => {
            format!("unknown_wire/unsupported-wire: {error}")
        }
        _ => format!("invalid-request: invalid provider configuration: {error}"),
    };
    Box::new(CommandResult::failure(Category::Refusal, message))
}

/// FR-006's FR-561 preflight exception for routed `prove` and `generate`:
/// keep the refusal exit code while writing no primary-output bytes before
/// provider startup.
#[implements("FR-006-AC-24", "FSpec-FR-833-AC-17", "FSpec-FR-561-AC-2")]
fn load_routed_provider_config(
    arguments: &ProviderArguments,
    operation: Operation,
) -> Result<crate::provider_config::ProviderConfig, Box<CommandResult>> {
    load_provider_config(arguments, operation).map_err(|mut refusal| {
        refusal.output = CommandOutput::ConfigurationPreflight;
        refusal
    })
}

/// The configured providers of one run: FSL's engines, the process sessions
/// the driver shuts down after the run, and their admitted descriptors.
pub(super) struct StartedProviders {
    pub(super) engines: Vec<fsl_analyze::analyze::Engine>,
    sessions: Vec<crate::analyze_provider::SharedSession>,
    pub(super) descriptors: Vec<fsl_route::BackendDescriptor>,
    manifests: Vec<filament_driver::ProviderManifest>,
}

/// Startup retains platform refusals separately from invalid provider registration.
pub(super) enum ProviderStartFailure {
    UnsupportedPlatform {
        limit: &'static str,
        platform: &'static str,
    },
    Host {
        name: String,
        error: Box<CliProviderError>,
    },
    Registration(String),
}

impl ProviderStartFailure {
    #[implements("FR-006-AC-27")]
    pub(super) fn from_adapter(name: &str, error: CliProviderError) -> Self {
        if let crate::process_provider::AdapterError::Start(host) = &error {
            if let filament_plugin_host::PluginError::UnsupportedPlatform { limit, platform } =
                host.primary_cause()
            {
                return Self::UnsupportedPlatform { limit, platform };
            }
        }
        Self::Host {
            name: name.to_owned(),
            error: Box::new(error),
        }
    }

    #[implements("FR-006-AC-27")]
    pub(super) fn into_result(self, operation: Operation) -> CommandResult {
        match self {
            Self::UnsupportedPlatform { limit, platform } => CommandResult::failure(
                Category::Unsupported,
                format!(
                    "unsupported-on-platform: --provider-limit {limit} cannot be enforced on {platform}"
                ),
            ),
            Self::Host { name, error } => {
                CommandResult::input_refusal(operation, start_failure_message(&name, &error))
            }
            Self::Registration(message) => CommandResult::input_refusal(operation, message),
        }
    }
}

/// What a configured provider at path `name` did wrong while starting: the
/// operating system's reason when it did not launch, the admission refusal
/// when its hello was refused, otherwise what the host saw it do.
fn start_failure_message(name: &str, error: &CliProviderError) -> String {
    use crate::process_provider::{describe_host_failure, AdapterError};
    use filament_plugin_host::PluginError;

    let detail = match error {
        AdapterError::Start(host) | AdapterError::Shutdown(host) => {
            if let PluginError::Spawn { path, source } = host.primary_cause() {
                let program = path.display().to_string();
                return if program == name {
                    format!("process provider `{name}` did not start: {source}")
                } else {
                    format!(
                        "process provider `{name}` did not start: its launcher `{program}` \
                         could not be started: {source}"
                    )
                };
            }
            describe_host_failure(host)
        }
        AdapterError::Request(host) => describe_host_failure(host),
        AdapterError::Encode(detail) | AdapterError::Convert(detail) => detail.clone(),
        AdapterError::MissingAdmittedDescriptor => {
            "its hello was admitted without a descriptor".to_owned()
        }
    };
    format!("process provider `{name}` did not register: {detail}")
}

/// A driver registration refusal with each FSL refusal it holds.
fn driver_refusal_message(refusal: &filament_driver::DriverRefusal) -> String {
    match refusal {
        filament_driver::DriverRefusal::Registration(refusals) => refusals
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
        other => other.to_string(),
    }
}

impl StartedProviders {
    /// Shut every started session down, whether or not FSL called it.
    pub(super) fn close(self) {
        drop(self.engines);
        for session in self.sessions {
            let taken = session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(session) = taken {
                let _ = filament_driver::ProcessProviderSession::shutdown(session);
            }
        }
    }
}

/// Start each configured provider and admit its `hello` manifest with
/// `Process` origin (FSL FR-635 "Where provider manifests come from"). A
/// provider that does not start, or advertises neither unbounded value
/// validity nor unbounded temporal satisfaction, fails registration;
/// the providers already started are shut down. Every
/// session works under the run's one limit set (FSpec FR-777).
#[implements("FR-005-AC-26", "FR-006-AC-25", "FR-006-AC-27", "FR-022-AC-15")]
pub(super) fn start_providers(
    config: crate::provider_config::ProviderConfig,
    limits: &fsl_analyze::provider::ProviderLimits,
    memory_limit_requested: bool,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
) -> Result<StartedProviders, ProviderStartFailure> {
    let smt = config
        .linked_smt
        .map(|selection| {
            let (descriptor, engine) =
                filament_driver::linked_smt_engine(selection.cvc5_path, selection.z3_path)
                    .map_err(|error| ProviderStartFailure::Registration(error.to_string()))?;
            let manifest = crate::backend_provider::retain_linked_manifest(&engine)
                .map_err(|error| ProviderStartFailure::Registration(error.to_string()))?;
            Ok::<_, ProviderStartFailure>((descriptor, engine, manifest))
        })
        .transpose()?;
    let mut started: Vec<CliProviderSession> = Vec::new();
    let shut = |started: Vec<CliProviderSession>| {
        for session in started {
            let _ = filament_driver::ProcessProviderSession::shutdown(session);
        }
    };
    for configured in config.providers {
        let name = configured.path.display().to_string();
        match start_configured_provider(
            &configured,
            limits,
            memory_limit_requested,
            signals,
            cancel,
        ) {
            Ok(session) => {
                match session.memory_enforcement() {
                    filament_plugin_host::MemoryEnforcement::Enforced => {}
                    filament_plugin_host::MemoryEnforcement::NotEnforcedOnPlatform => {
                        emit_diagnostic(
                            "ProviderMemoryLimit",
                            &format!(
                                "process provider `{name}`: max_memory_bytes is not enforced on this platform"
                            ),
                        )
                    }
                }
                started.push(session);
            }
            Err(error) => {
                shut(started);
                return Err(ProviderStartFailure::from_adapter(&name, error));
            }
        }
    }
    // FR-006-AC-26: distinct sessions with one admitted identity stop before
    // negotiation, close every session, and return the CLI's InvalidRequest
    // input refusal naming the identity.
    let mut identities = BTreeSet::new();
    let repeated = started.iter().find_map(|session| {
        let identity = filament_driver::ProcessProviderSession::descriptor(session)
            .id()
            .as_str()
            .to_owned();
        (!identities.insert(identity.clone())).then_some(identity)
    });
    if let Some(identity) = repeated {
        shut(started);
        return Err(ProviderStartFailure::Registration(format!(
            "configured process providers repeat admitted identity `{identity}`"
        )));
    }
    let admissions = started
        .iter()
        .map(|session| {
            (
                filament_driver::ProcessProviderSession::descriptor(session).clone(),
                filament_driver::ProcessProviderSession::manifest(session).clone(),
            )
        })
        .chain(
            smt.as_ref()
                .map(|(descriptor, _, manifest)| (descriptor.clone(), manifest.clone())),
        );
    let registered = build_linked_providers(&[])
        .map_err(|error| driver_refusal_message(&error))
        .and_then(|mut linked| {
            linked
                .register_admitted(admissions)
                .map_err(|error| driver_refusal_message(&error))?;
            Ok(linked.manifest_snapshot())
        });
    let manifest = match registered {
        Ok(manifest) => std::sync::Arc::<[filament_driver::ProviderManifest]>::from(manifest),
        Err(error) => {
            shut(started);
            return Err(ProviderStartFailure::Registration(format!(
                "configured providers did not register: {error}"
            )));
        }
    };
    let mut providers = StartedProviders {
        engines: Vec::new(),
        sessions: Vec::new(),
        descriptors: Vec::new(),
        manifests: manifest.to_vec(),
    };
    if let Some((descriptor, engine, _)) = smt {
        providers.engines.push(engine);
        providers.descriptors.push(descriptor);
    }
    let mut refusal = None;
    for session in started {
        let descriptor = filament_driver::ProcessProviderSession::descriptor(&session).clone();
        let tool = manifest_tool(filament_driver::ProcessProviderSession::manifest(&session));
        let shared = std::sync::Arc::new(std::sync::Mutex::new(Some(session)));
        providers.sessions.push(std::sync::Arc::clone(&shared));
        if refusal.is_some() {
            continue;
        }
        let Some(tool) = tool else {
            refusal = Some(format!(
                "process provider `{}` did not register: its hello manifest names no `tool`",
                descriptor.id().as_str()
            ));
            continue;
        };
        let hybrid = descriptor
            .dynamics()
            .is_some_and(|kinds| kinds.contains(&fsl_route::DynamicsKind::Hybrid))
            && descriptor.advertises().any(|(kind, mode)| {
                kind == filament_checked::model::capability::Capability::TemporalSatisfaction
                    && mode == fsl_route::Mode::Unbounded
            });
        let value = descriptor.advertises().any(|(kind, mode)| {
            kind == filament_checked::model::capability::Capability::ValueValidity
                && mode == fsl_route::Mode::Unbounded
        });
        let temporal = descriptor.advertises().any(|(kind, mode)| {
            kind == filament_checked::model::capability::Capability::TemporalSatisfaction
                && mode == fsl_route::Mode::Unbounded
        });
        let engine = if hybrid && value {
            Err(format!(
                "`{}` advertises both unbounded value-validity and unbounded \
                 temporal-satisfaction with hybrid dynamics; one process engine \
                 cannot currently dispatch both capability groups",
                descriptor.id().as_str()
            ))
        } else if hybrid {
            fsl_analyze::analyze::Engine::hybrid_process(
                descriptor.clone(),
                tool,
                Box::new(crate::analyze_provider::HybridSessionProvider { session: shared }),
            )
            .map_err(|error| error.to_string())
        } else if value || temporal {
            let provider = crate::analyze_provider::SessionProvider {
                session: shared,
                manifest: std::sync::Arc::clone(&manifest),
            };
            fsl_analyze::analyze::Engine::external(descriptor.clone(), tool, Box::new(provider))
                .map_err(|error| error.to_string())
        } else {
            Err(format!(
                "`{}` advertises neither unbounded value-validity nor unbounded \
                temporal-satisfaction",
                descriptor.id().as_str()
            ))
        };
        match engine {
            Ok(engine) => {
                providers.engines.push(engine);
                providers.descriptors.push(descriptor);
            }
            Err(error) => refusal = Some(format!("process provider did not register: {error}")),
        }
    }
    match refusal {
        Some(refusal) => {
            providers.close();
            Err(ProviderStartFailure::Registration(refusal))
        }
        None => Ok(providers),
    }
}

/// The FSpec FR-331 `tool` of an admitted hello manifest: the retained
/// descriptor's `{name, version}`, or `None` when it names none.
fn manifest_tool(
    manifest: &filament_driver::ProviderManifest,
) -> Option<fsl_analyze::analyze::BackendTool> {
    let descriptor: serde_json::Value = serde_json::from_slice(manifest.wire.as_deref()?).ok()?;
    let tool = descriptor.get("tool")?;
    fsl_analyze::analyze::BackendTool::new(
        tool.get("name")?.as_str()?,
        tool.get("version")?.as_str()?,
    )
    .ok()
}

/// Start one configured process provider under the run's transport limits
/// and Unix process resource limits and admit its `hello`.
fn start_configured_provider(
    configured: &crate::provider_config::ProviderEntry,
    limits: &fsl_analyze::provider::ProviderLimits,
    memory_limit_requested: bool,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
) -> Result<CliProviderSession, CliProviderError> {
    let max_frame_bytes = limits.max_frame_bytes;
    let provider = crate::process_provider::HostProcessProvider::new(
        signals.clone(),
        move |manifest: &crate::backend_provider::ManifestStage| {
            manifest
                .admit_process(max_frame_bytes)
                .map(|admitted| (admitted.descriptor().clone(), admitted.manifest().clone()))
        },
        crate::process_provider::encode_fr331_request as CliProviderEncode,
        crate::process_provider::validate_fr331_response as CliProviderValidate,
        crate::process_provider::convert_fr331_response as CliProviderConvert,
    );
    let arguments = configured
        .arguments
        .iter()
        .map(OsString::from)
        .collect::<Vec<_>>();
    let limits = ProcessProviderLimits {
        max_frame_bytes: limits.max_frame_bytes,
        max_total_bytes: limits.max_total_bytes,
        max_stderr_bytes: limits.max_stderr_bytes,
        max_memory_bytes: limits.max_memory_bytes,
        memory_limit_requested,
        max_cpu_ms: limits.max_cpu_ms,
        cancellation_grace: std::time::Duration::from_millis(limits.grace_ms),
    };
    provider.start(&configured.path, &arguments, limits, cancel)
}

/// Read the `native-analyze/1` request, have FSL analyze its items under the
/// driver's negotiation, and keep FSL FR-621's document with its exit code,
/// or FR-624's whole-request refusal.
///
/// The run is one signal-reporting session: SIGINT or SIGTERM cancels FSL's
/// handle with cause `requested`, and the verb writes the outcome FSL settles
/// for it (FSL FR-624 `cancelled`, exit 22) rather than dying by the signal.
#[implements("FR-022-AC-6", "FSL-FR-567-AC-9", "FR-865-AC-27")]
pub(super) fn analyze(options: &RequestOptions, format: OutputFormat) -> CommandResult {
    if options.flow_report {
        return analyze_flow_report_file(options, format);
    }
    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Analyze)) {
        Ok(limits) => limits,
        Err(message) => return CommandResult::input_refusal(Operation::Analyze, message),
    };
    let config = match load_provider_config(&options.providers, Operation::Analyze) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let path = options.path.clone();
    let mut route_observations = Vec::new();
    let exact_product = std::cell::Cell::new(None);
    let ran = with_started_providers(
        config,
        &options.providers,
        true,
        |negotiation, engines, provider_options, cancel, _signals| {
            let mut observe = |receipt: fsl_command::command::AnalyzeRouteObservation<'_>| {
                use fsl_command::command::AnalyzeRouteStage;

                let (stage, refused) = match receipt.stage {
                    AnalyzeRouteStage::Attempted => ("attempted", None),
                    AnalyzeRouteStage::Admitted => ("admitted", None),
                    AnalyzeRouteStage::NativeEntry => ("native_entry", None),
                    AnalyzeRouteStage::NativeReturned { refused } => {
                        ("native_returned", Some(refused))
                    }
                };
                let execution_class = match receipt.execution_class {
                    Some(fsl_command::command::ExecutedRouteClass::General) => Some("general"),
                    Some(fsl_command::command::ExecutedRouteClass::Compiled) => Some("compiled"),
                    Some(fsl_command::command::ExecutedRouteClass::Mixed) => Some("mixed"),
                    None => None,
                };
                route_observations.push(serde_json::json!({
                    "request_index": receipt.request_index.get(),
                    "backend": receipt.backend.map(|backend| backend.as_str()),
                    "stage": stage,
                    "refused": refused,
                    "execution_class": execution_class,
                }));
            };
            let route_observer: Option<fsl_command::command::AnalyzeRouteObserver<'_>> =
                if options.observe_routes {
                    Some(&mut observe)
                } else {
                    None
                };
            let observe_phase = |receipt: command::AnalyzePhaseObservation| {
                if receipt.phase == command::AnalyzePhase::ExactProductConstruction {
                    exact_product.set(receipt.exact_product);
                }
            };
            let phases = options
                .observe_routes
                .then_some(&observe_phase as command::AnalyzePhaseObserver<'_>);
            filament_driver::analyze(
                &path,
                RunLimits::default(),
                &caller,
                negotiation,
                engines,
                provider_options,
                cancel,
                route_observer,
                phases,
            )
        },
    );
    if options.observe_routes {
        let completed = ran
            .as_ref()
            .ok()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(|result| matches!(result.exit_code, 0 | 10));
        let mut returned = route_observations
            .iter()
            .filter(|row| row["stage"] == "native_returned");
        let unique_exact = returned.next().is_some_and(|row| row["backend"] == "en-5")
            && returned.next().is_none();
        let mut sidecar = serde_json::json!({
            "format": "fsl-analyze-route-observation/1",
            "observations": route_observations,
        });
        if let Some(work) = exact_product.get().filter(|_| completed && unique_exact) {
            let route = command::RequestRouteEvidence::ExactProbabilityProduct;
            sidecar["method"] = route.method().into();
            sidecar["storage"] = route.storage().into();
            sidecar["work"] = serde_json::json!({
                "states": work.states,
                "transitions": work.transitions,
            });
        }
        if let Ok(encoded) = ix_cli_kit::json::encode_canonical(&sidecar, false) {
            let _ = writeln!(std::io::stderr().lock(), "{encoded}");
        }
    }
    let written = match ran {
        Ok(Ok(written)) => written,
        Ok(Err(failure)) => return failure.into_result(Operation::Analyze),
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    match written {
        Ok(result) => {
            let exit_code = result.exit_code;
            let (document, sources) = result.into_document_and_sources();
            lifecycle_result(document, exit_code, format, "analyze", &sources)
        }
        Err(error) => CommandResult::document(error.outcome_document()),
    }
}

/// Read and analyze a Quire flow report through the existing FSL flow API.
/// Provider and run-limit options are refused by `RequestOptions` because
/// this API uses the native analyze defaults and has no provider inputs.
fn analyze_flow_report_file(options: &RequestOptions, format: OutputFormat) -> CommandResult {
    let max_report_bytes = fsl_cst::SyntaxLimits::default().source_bytes;
    let report = match read_source(&options.path, max_report_bytes) {
        Ok(report) => report,
        Err(error) => {
            return CommandResult::input_refusal(
                Operation::Analyze,
                format!(
                    "could not read flow report {}: {error}",
                    options.path.display()
                ),
            );
        }
    };
    if report.len() > max_report_bytes {
        return CommandResult::input_refusal(
            Operation::Analyze,
            format!("flow report exceeds the {max_report_bytes}-byte intake limit"),
        );
    }
    let config = match load_provider_config(&options.providers, Operation::Analyze) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let ran = with_started_providers(
        config,
        &options.providers,
        true,
        move |negotiation, _engines, _provider_options, cancel, _signals| {
            command::analyze_flow_report(&report, negotiation, cancel)
        },
    );
    let written = match ran {
        Ok(Ok(written)) => written,
        Ok(Err(failure)) => return failure.into_result(Operation::Analyze),
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    match written {
        Ok(result) => lifecycle_result(
            result.value.as_value().clone(),
            result.exit_code,
            format,
            "analyze",
            result.sources(),
        ),
        Err(command::FlowAnalyzeError::Native(error)) => {
            CommandResult::document(error.outcome_document())
        }
        Err(command::FlowAnalyzeError::Io(error)) => CommandResult::failure(
            Category::InternalFailure,
            format!("could not prepare flow analysis: {error}"),
        ),
    }
}

/// Read and settle one `native-prove/1` request through FSL's shared
/// prove/provider lifecycle, preserving its typed outcome and exit category.
#[implements(
    "FSpec-FR-833-AC-1",
    "FSpec-FR-833-AC-2",
    "FSpec-FR-833-AC-6",
    "FSpec-FR-833-AC-7",
    "FSpec-FR-833-AC-14",
    "FSpec-FR-833-AC-16",
    "FR-865-AC-27"
)]
pub(super) fn prove(
    options: &RequestOptions,
    format: OutputFormat,
    raw_arguments: &[OsString],
) -> CommandResult {
    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Prove)) {
        Ok(limits) => limits,
        Err(message) => return CommandResult::input_refusal(Operation::Prove, message),
    };
    #[cfg(target_os = "linux")]
    {
        super::proof_runtime::supervise(&caller, &options.providers, format, raw_arguments)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (caller, format, raw_arguments);
        CommandResult::failure(
            Category::Unsupported,
            "containment-unavailable: native prove requires a verified proof process boundary",
        )
    }
}

/// Inside one signal session, start the configured providers under `limits`,
/// build the driver's negotiation over them and FSL's engines, run `entry`
/// with them, and shut every session down once it returns. A `reporting`
/// session consumes a received signal so the command writes FSL's
/// cancellation outcome (FR-022); otherwise the signal is re-raised after
/// cleanup (FR-006-AC-4).
#[implements("FR-004-AC-13")]
pub(super) fn with_started_providers<T>(
    config: crate::provider_config::ProviderConfig,
    arguments: &ProviderArguments,
    reporting: bool,
    entry: impl FnOnce(
        &mut filament_driver::AnalyzeNegotiation,
        Vec<fsl_analyze::analyze::Engine>,
        &fsl_analyze::provider::ProviderOptions,
        &Cancel,
        &crate::signals::SignalContext,
    ) -> T,
) -> io::Result<Result<T, ProviderStartFailure>> {
    let limits = arguments.limits;
    let memory_limit_requested = arguments.memory_limit_requested();
    crate::signals::run_local(move |signals| {
        let cancel = crate::signals::execution_cancel(&signals);
        let _session = if reporting {
            signals.activate_reporting(cancel.as_ref().clone())
        } else {
            signals.activate(cancel.as_ref().clone())
        };
        enter_with_providers(
            config,
            &limits,
            memory_limit_requested,
            &signals,
            cancel.as_ref(),
            entry,
        )
    })
}

/// Start the providers under an already-active signal session and its one
/// cancellation handle, run `entry`, and shut every session down.
fn enter_with_providers<T>(
    config: crate::provider_config::ProviderConfig,
    limits: &fsl_analyze::provider::ProviderLimits,
    memory_limit_requested: bool,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
    entry: impl FnOnce(
        &mut filament_driver::AnalyzeNegotiation,
        Vec<fsl_analyze::analyze::Engine>,
        &fsl_analyze::provider::ProviderOptions,
        &Cancel,
        &crate::signals::SignalContext,
    ) -> T,
) -> Result<T, ProviderStartFailure> {
    let mut providers = start_providers(config, limits, memory_limit_requested, signals, cancel)?;
    let mut negotiation =
        match filament_driver::AnalyzeNegotiation::with_providers(&providers.descriptors) {
            Ok(negotiation) => negotiation,
            Err(error) => {
                providers.close();
                return Err(ProviderStartFailure::Registration(error.to_string()));
            }
        };
    let engines = match filament_driver::run_engines(std::mem::take(&mut providers.engines)) {
        Ok(engines) => engines,
        Err(error) => {
            providers.close();
            return Err(ProviderStartFailure::Registration(error.to_string()));
        }
    };
    let options = fsl_analyze::provider::ProviderOptions {
        provider_limits: *limits,
        ..fsl_analyze::provider::ProviderOptions::default()
    };
    let written = entry(&mut negotiation, engines, &options, cancel, signals);
    providers.close();
    Ok(written)
}

/// Start process providers for generation, retain their admitted descriptor
/// and FR-331 manifest pairs for the driver registry, and always shut down
/// every started session after FSL settles the request.
fn with_started_generation_providers<T: Send + 'static>(
    config: crate::provider_config::ProviderConfig,
    arguments: &ProviderArguments,
    entry: impl FnOnce(&[fsl_route::BackendDescriptor], &[filament_driver::ProviderManifest], &Cancel) -> T
        + Send
        + 'static,
) -> io::Result<Result<T, ProviderStartFailure>> {
    let limits = arguments.limits;
    let memory_limit_requested = arguments.memory_limit_requested();
    crate::signals::run(move |signals| {
        let cancel = Cancel::new();
        let _session = signals.activate_reporting(cancel.clone());
        let providers =
            start_providers(config, &limits, memory_limit_requested, &signals, &cancel)?;
        let result = entry(&providers.descriptors, &providers.manifests, &cancel);
        providers.close();
        Ok(result)
    })
}

/// Start configured process providers around the public run coordinator.
#[implements("FR-004-AC-11", "FR-004-AC-12", "FR-004-AC-13")]
fn run_with_providers(
    options: RunOptions,
    config: crate::provider_config::ProviderConfig,
    clocks: Option<Box<serde_json::value::RawValue>>,
    selected: &command::LinkedExecution,
    signals: &crate::signals::SignalContext,
    cancel: &Cancel,
) -> CommandResult {
    let request_limits = request_override_maps(&options.limits);
    let ran = enter_with_providers(
        config,
        &options.providers.limits,
        options.providers.memory_limit_requested(),
        signals,
        cancel,
        |negotiation, engines, provider_options, cancel, _signals| {
            let request = provider_run_request(
                &options,
                negotiation,
                clocks.as_deref(),
                &request_limits,
                engines,
                *provider_options,
            );
            run_selected(request, selected, cancel)
        },
    );
    match ran {
        Ok(written) => run_result(written, options.observe_routes),
        Err(failure) => failure.into_result(Operation::Execute),
    }
}

#[implements("FR-002-AC-46")]
pub(super) fn write_command_route(
    operation: &'static str,
    route: Option<command::RequestRouteEvidence>,
) {
    let Some(route) = route else {
        return;
    };
    let observation = serde_json::json!({
        "format": "filament-command-route-observation/1",
        "operation": operation,
        "method": route.method(),
        "storage": route.storage(),
    });
    if let Ok(encoded) = ix_cli_kit::json::encode_canonical(&observation, false) {
        let _ = writeln!(std::io::stderr().lock(), "{encoded}");
    }
}

#[implements("FR-003-AC-10")]
pub(super) fn plain_run_request<'a>(
    options: &'a RunOptions,
    negotiation: &'a mut filament_driver::AnalyzeNegotiation,
    clocks: Option<&'a serde_json::value::RawValue>,
    limits: &'a BTreeMap<fsl_foundation::Setting, u64>,
    providers: Vec<fsl_analyze::analyze::Engine>,
) -> command::RunRequest<'a> {
    run_request_with_route_options(
        options,
        negotiation,
        clocks,
        limits,
        providers,
        fsl_analyze::provider::ProviderOptions::default(),
    )
}

#[implements("FR-003-AC-10")]
pub(super) fn provider_run_request<'a>(
    options: &'a RunOptions,
    negotiation: &'a mut filament_driver::AnalyzeNegotiation,
    clocks: Option<&'a serde_json::value::RawValue>,
    limits: &'a BTreeMap<fsl_foundation::Setting, u64>,
    providers: Vec<fsl_analyze::analyze::Engine>,
    provider_options: fsl_analyze::provider::ProviderOptions,
) -> command::RunRequest<'a> {
    run_request_with_route_options(
        options,
        negotiation,
        clocks,
        limits,
        providers,
        provider_options,
    )
}

/// Build a run request for either route from the same canonical setting map.
/// The provider route changes only its provider options; request limits and
/// caller overrides must stay identical to the plain route.
#[implements("FR-002-AC-45")]
fn run_request_with_route_options<'a>(
    options: &'a RunOptions,
    negotiation: &'a mut filament_driver::AnalyzeNegotiation,
    clocks: Option<&'a serde_json::value::RawValue>,
    limits: &'a BTreeMap<fsl_foundation::Setting, u64>,
    providers: Vec<fsl_analyze::analyze::Engine>,
    provider_options: fsl_analyze::provider::ProviderOptions,
) -> command::RunRequest<'a> {
    let mut request = command::RunRequest::new(&options.path, negotiation);
    request.limits = options.intake_limits;
    request.overrides = run_request_overrides(clocks, limits);
    request.providers = providers;
    request.options = provider_options;
    request
}

#[implements("FR-003-AC-10")]
pub(super) fn run_request_overrides<'a>(
    clocks: Option<&'a serde_json::value::RawValue>,
    limits: &'a BTreeMap<fsl_foundation::Setting, u64>,
) -> command::RequestOverrides<'a> {
    command::RequestOverrides {
        clocks,
        limits: (!limits.is_empty()).then_some(limits),
        ..Default::default()
    }
}

/// `fsl replay`: FSL replays the `native-replay/1` request's FSpec FR-336
/// replay request (FSL FR-862, FSpec FR-715) and the verb writes the FR-323
/// `results` document in machine mode and FSL's FR-865 text of the replay
/// outcome otherwise, with FSL's exit code. The request is read only by FSL's
/// one replay reader, which refuses a `clocks` member at stage `request`
/// because a replay takes its clocks from the proving package (FSL FR-640).
/// Raw duplicate admission precedes format selection. Retained frame transport
/// uses the bounded packet codec and Codegen's independent native selection;
/// provider options/configuration are validated without starting sessions.
/// If the probe cannot classify a request, the generic provider lifecycle
/// and FSL reader still own its refusal (FR-006).
#[implements("FR-026-AC-1")]
#[implements("FR-026-AC-2")]
#[implements(
    "FR-006-AC-34",
    "FR-026-AC-5",
    "FR-026-AC-6",
    "FR-026-AC-7",
    "FR-026-AC-9"
)]
pub(super) fn replay(options: &RequestOptions, format: OutputFormat) -> CommandResult {
    use crate::frame_replay::IntakeError;
    use fsl_foundation::unique_json::UniqueJsonError;

    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Replay)) {
        Ok(limits) => limits,
        Err(message) => {
            return with_format(
                CommandResult::input_refusal(Operation::Replay, message),
                format,
            );
        }
    };
    let config = match load_provider_config(&options.providers, Operation::Replay) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    match crate::signals::run_local(move |signals| {
        let cancel = Cancel::new();
        let session = signals.activate_reporting(cancel.clone());
        let _deadline = match crate::signals::DeadlineGuard::new(
            cancel.clone(),
            std::time::Duration::from_millis(caller.deadline_ms()),
        ) {
            Ok(deadline) => deadline,
            Err(error) => {
                return CommandResult::failure(
                    Category::InternalFailure,
                    format!("could not initialize replay deadline: {error}"),
                );
            }
        };
        let raw = match crate::frame_replay::read(
            &options.path,
            RunLimits::default().request_bytes,
            &cancel,
        ) {
            Ok(raw) => raw,
            // Reading and syntax failures cannot identify a retained frame.
            // A duplicate is rejected here because it can change selection.
            Err(IntakeError::Read(_) | IntakeError::Bytes { .. }) => {
                return replay_generic_in_session(
                    options, caller, config, format, &cancel, &signals,
                );
            }
            Err(IntakeError::Json(error))
                if !matches!(error, UniqueJsonError::Duplicate { .. }) =>
            {
                return replay_generic_in_session(
                    options, caller, config, format, &cancel, &signals,
                );
            }
            Err(error) => return frame_intake_refusal(error, &options.path, format),
        };
        let selected = raw
            .value()
            .get("format")
            .and_then(serde_json::Value::as_str);
        if selected == Some("native-frame-replay/1") {
            return replay_frame(options, &caller, &raw, &cancel, _deadline, session, format);
        }
        if let Some(other) =
            selected.filter(|selected| *selected != WireFormat::ReplayRequest.as_str())
        {
            return with_format(
                CommandResult::unknown_format_refusal(
                    Operation::Replay,
                    format!(
                        "`replay` reads a `{}` or `native-frame-replay/1` request; `{}` has format `{other}`",
                        WireFormat::ReplayRequest.as_str(),
                        options.path.display()
                    ),
                ),
                format,
            );
        }
        replay_generic_in_session(options, caller, config, format, &cancel, &signals)
    }) {
        Ok(result) => result,
        Err(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("could not initialize process signal handling: {error}"),
        ),
    }
}

#[implements("FR-026-AC-1", "FR-026-AC-2")]
fn replay_generic_in_session(
    options: &RequestOptions,
    caller: CommandLimits,
    config: crate::provider_config::ProviderConfig,
    format: OutputFormat,
    cancel: &Cancel,
    signals: &crate::signals::SignalContext,
) -> CommandResult {
    let path = options.path.clone();
    let limits = options.providers.limits;
    let memory_limit_requested = options.providers.memory_limit_requested();
    let mut providers =
        match start_providers(config, &limits, memory_limit_requested, signals, cancel) {
            Ok(providers) => providers,
            Err(error) => return error.into_result(Operation::Replay),
        };
    let negotiation =
        match filament_driver::AnalyzeNegotiation::with_providers(&providers.descriptors) {
            Ok(negotiation) => negotiation,
            Err(error) => {
                providers.close();
                return CommandResult::failure(
                    Category::InternalFailure,
                    format!("could not register replay providers: {}", error),
                );
            }
        };
    let engines = match filament_driver::run_engines(std::mem::take(&mut providers.engines)) {
        Ok(engines) => engines,
        Err(error) => {
            providers.close();
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize replay engines: {error:?}"),
            );
        }
    };
    let provider_options = fsl_analyze::provider::ProviderOptions {
        provider_limits: limits,
        ..fsl_analyze::provider::ProviderOptions::default()
    };
    let _ = (negotiation, engines, provider_options);
    let replayed =
        command::replay_with_limits_and_cancel(&path, RunLimits::default(), &caller, cancel);
    providers.close();
    match replayed {
        Ok(result) => replay_success_result(
            result.outcome,
            result.value.as_value().clone(),
            result.exit_code,
            format,
        ),
        Err(error) => with_format(CommandResult::document(error.outcome_document()), format),
    }
}

fn replay_success_result(
    document: Option<OutcomeDocument>,
    native_value: serde_json::Value,
    exit_code: u8,
    format: OutputFormat,
) -> CommandResult {
    match document {
        Some(document) => with_format(CommandResult::document(document), format),
        None => with_format(native_result(native_value, exit_code), format),
    }
}

#[implements("FR-026-AC-6", "FR-026-AC-7")]
pub(super) fn frame_intake_refusal(
    error: crate::frame_replay::IntakeError,
    path: &Path,
    format: OutputFormat,
) -> CommandResult {
    use crate::frame_replay::IntakeError;
    use fsl_command::replay_request::ReplayLeafReadError;

    let bound_exceeded = |bound| {
        fsl_replay::ReplayRefusal::Request(
            fsl_replay_base::request::ReplayRequestRefusal::BoundExceeded(bound),
        )
    };
    let input_refusal = |message: String| {
        with_format(
            CommandResult::input_refusal(Operation::Replay, message),
            format,
        )
    };
    let native = match error {
        IntakeError::Cancelled(cause) => {
            fsl_replay::ReplayRefusal::ValueMaterialization(filament_exact::Stop::Cancelled {
                cause,
            })
        }
        IntakeError::BoundedStop(stop) => fsl_replay::ReplayRefusal::ValueMaterialization(stop),
        IntakeError::EnvelopeBound(bound) => bound_exceeded(bound),
        IntakeError::Leaf(error) => match *error {
            ReplayLeafReadError::Stopped { stop, .. } => {
                fsl_replay::ReplayRefusal::ValueMaterialization(stop)
            }
            ReplayLeafReadError::Bound { bound, .. } => bound_exceeded(bound),
            other => return input_refusal(other.to_string()),
        },
        IntakeError::Deadline(error) => {
            return CommandResult::failure(Category::InternalFailure, error);
        }
        other => return input_refusal(other.to_string()),
    };
    frame_native_refusal(&native, path, format)
}

#[implements("FR-026-AC-3", "FR-026-AC-5")]
fn frame_native_refusal(
    refusal: &fsl_replay::ReplayRefusal,
    path: &Path,
    format: OutputFormat,
) -> CommandResult {
    with_format(
        CommandResult::document(replay_refusal_document(refusal, path.to_str())),
        format,
    )
}

#[implements("FR-006-AC-34", "FR-026-AC-5", "FR-026-AC-6", "FR-026-AC-7")]
fn replay_frame(
    options: &RequestOptions,
    command_limits: &CommandLimits,
    raw: &crate::frame_replay::RawDocument,
    cancel: &Cancel,
    inherited_deadline: crate::signals::DeadlineGuard,
    reporting_session: crate::signals::ActiveSession,
    format: OutputFormat,
) -> CommandResult {
    let mut caller = fsl_replay::CallerLimits::default();
    for (setting, value) in options.limits.values() {
        // The command's deadline guard already enforces this setting; FSL's
        // replay limits hold no field for it.
        if *setting == fsl_foundation::Setting::EvaluationDeadlineMs {
            continue;
        }
        if let Some(bound) = fsl_foundation::setting::value_limit_field(&mut caller.value, *setting)
        {
            *bound = *value;
        } else if !caller.set_bound(*setting, *value) {
            return with_format(
                CommandResult::input_refusal(
                    Operation::Replay,
                    format!("retained replay has no caller grant for {}", setting.name()),
                ),
                format,
            );
        }
    }
    let intake = || {
        let transport = raw.frame(cancel)?;
        let limits = RunLimits::default();
        let bounds = filament_exact::Bounds::new(caller.value, cancel.clone());
        let storage = filament_exact::StorageBudget::new(
            filament_exact::StorageClass::Retained,
            command_limits.emit_output_bytes(),
        );
        let directory = options
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let wire = transport.request(
            directory,
            command_limits.replay_input_bytes(),
            limits.dependent_bytes,
            &bounds,
            &storage,
            cancel,
        )?;
        let request_deadline = wire
            .stage_limits
            .get(fsl_foundation::Setting::EvaluationDeadlineMs.name())
            .copied();
        let effective_deadline = replay_deadline_ms(command_limits.deadline_ms(), request_deadline);
        let request_guard = shorter_replay_deadline(
            &inherited_deadline,
            effective_deadline,
            command_limits.deadline_ms(),
        )
        .map_err(|error| crate::frame_replay::IntakeError::Deadline(error.to_string()))?;
        if request_guard
            .as_ref()
            .and_then(crate::signals::DeadlineGuard::poll)
            .is_some()
        {
            return Err(crate::frame_replay::IntakeError::Cancelled(
                cancel
                    .cause()
                    .unwrap_or(filament_exact::CancelCause::Deadline),
            ));
        }
        let graph = fsl_package_base::wire_id::WireGraph::read_package_bytes_bounded(
            wire.package.bytes(),
            &bounds,
            &storage,
        )?;
        let packet = transport.packet(&graph, caller.replay, &bounds, &storage, cancel)?;
        Ok::<_, crate::frame_replay::IntakeError>((wire, packet, bounds, storage, request_guard))
    };
    let (wire, packet, bounds, storage, shorter_deadline) = match intake() {
        Ok(pair) => pair,
        Err(error) => return frame_intake_refusal(error, &options.path, format),
    };
    let deadline_cause = poll_replay_deadline(shorter_deadline.as_ref(), &inherited_deadline);
    if let Some(cause) = deadline_cause {
        return frame_native_refusal(&replay_cancel_refusal(cause), &options.path, format);
    }
    let prepared = match filament_driver::prepare_retained_frame_e9(wire, packet, &caller, cancel) {
        Ok(result) => result,
        Err(error) => return frame_codegen_refusal(error, &options.path, format),
    };
    let result = match filament_driver::replay_retained_frame_e9(prepared) {
        Ok(filament_driver::ReplayE9Result::Frame(result)) => result,
        Ok(_) => {
            return CommandResult::failure(
                Category::InternalFailure,
                "retained frame replay returned a different replay family",
            );
        }
        Err(refusal) => return frame_native_refusal(&refusal, &options.path, format),
    };
    let mut output = fsl_foundation::budget::OutputAdmission::new(
        fsl_foundation::budget::OutputAdmissionLimits {
            projected_nodes: fsl_foundation::setting::DEFAULT_OUTPUT_PROJECTED_NODES,
        },
    );
    let wire_limits = fsl_foundation::identity_text::WireLimits::new(&bounds, &storage);
    let row = match fsl_replay::settle::replay_result_function_json(
        result.result(),
        Some(&mut output),
        &wire_limits,
    ) {
        Ok(row) => row,
        Err(error) => {
            let error = command::RunError::new(
                Operation::Replay,
                command::RunCause::ReplayOutput {
                    row_position: 0,
                    error: Box::pin(error),
                },
                fsl_command::Sources::default(),
            );
            return with_format(CommandResult::document(error.outcome_document()), format);
        }
    };
    let decoded = serde_json::from_str(&row);
    let cause = poll_replay_deadline(shorter_deadline.as_ref(), &inherited_deadline);
    if let Some(cause) = cause {
        return frame_native_refusal(&replay_cancel_refusal(cause), &options.path, format);
    }
    let mut command_result = match decoded {
        Ok(row) => with_format(
            CommandResult::document(OutcomeDocument::from_replay_with_row(result.result(), row)),
            format,
        ),
        Err(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("native replay row is invalid JSON: {error}"),
        ),
    };
    command_result.publication_deadline = Some(crate::cli::PublicationDeadline {
        guard: shorter_deadline.unwrap_or(inherited_deadline),
        path: options.path.clone(),
        _session: reporting_session,
    });
    command_result
}

#[implements("FR-026-AC-2")]
pub(super) fn replay_deadline_ms(caller_ms: u64, request_ms: Option<u64>) -> u64 {
    request_ms.map_or(caller_ms, |request_ms| caller_ms.min(request_ms))
}

#[implements("FR-026-AC-2", "FR-026-AC-7")]
pub(super) fn shorter_replay_deadline(
    inherited: &crate::signals::DeadlineGuard,
    effective_ms: u64,
    caller_ms: u64,
) -> std::io::Result<Option<crate::signals::DeadlineGuard>> {
    (effective_ms < caller_ms)
        .then(|| inherited.shorter(std::time::Duration::from_millis(effective_ms)))
        .transpose()
}

#[implements("FR-026-AC-7")]
pub(super) fn poll_replay_deadline(
    shorter: Option<&crate::signals::DeadlineGuard>,
    inherited: &crate::signals::DeadlineGuard,
) -> Option<filament_exact::CancelCause> {
    shorter
        .and_then(crate::signals::DeadlineGuard::poll)
        .or_else(|| inherited.poll())
}

fn replay_cancel_refusal(cause: filament_exact::CancelCause) -> fsl_replay::ReplayRefusal {
    fsl_replay::ReplayRefusal::ValueMaterialization(filament_exact::Stop::Cancelled { cause })
}

#[implements("FR-026-AC-6", "FR-026-AC-7")]
pub(super) fn frame_codegen_refusal(
    error: filament_driver::RetainedFrameReplayError,
    path: &Path,
    format: OutputFormat,
) -> CommandResult {
    if let Some(native) = error.native_refusal() {
        return frame_native_refusal(native, path, format);
    }
    if let Some(fsl_replay::FrameReplayPreparationRefusal::Selection(refusal)) =
        error.preparation_refusal()
    {
        return with_format(
            CommandResult::document(
                OutcomeDocument::new(
                    Operation::Replay,
                    Some(fsl_replay::OutcomeStage::I1),
                    refusal.code().category(),
                )
                .with_diagnostics(vec![OutcomeDiagnostic::from_call_site_refusal(refusal)]),
            ),
            format,
        );
    }
    let message = error.to_string();
    // A stop keeps FSL's typed cancellation, deadline or limit category.
    let stopped = match error {
        filament_driver::RetainedFrameReplayError::Cancelled(cause) => {
            Some(replay_cancel_refusal(cause))
        }
        filament_driver::RetainedFrameReplayError::Preparation(refusal) => match *refusal {
            fsl_replay::FrameReplayPreparationRefusal::Stopped(record) => {
                Some(fsl_replay::ReplayRefusal::Stopped(record))
            }
            _ => None,
        },
        filament_driver::RetainedFrameReplayError::Envelope(
            fsl_replay_base::witness::WitnessRefusal::Stopped(stop),
        ) => Some(fsl_replay::ReplayRefusal::ValueMaterialization(stop)),
        _ => None,
    };
    if let Some(refusal) = stopped {
        return frame_native_refusal(&refusal, path, format);
    }
    with_format(
        CommandResult::input_refusal(Operation::Replay, message),
        format,
    )
}

/// Run FSL's ordered native-generate lifecycle with a driver-owned executor.
/// FSL owns request/input admission, selected-path resolution, settlement and
/// artifact publication; the CLI supplies only caller limits, the optional
/// output path and process-provider admissions.
#[implements("FR-002-AC-28")]
pub(super) fn generate(options: &GenerateOptions, format: OutputFormat) -> CommandResult {
    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Generate)) {
        Ok(limits) => limits,
        Err(message) => {
            return with_format(
                CommandResult::input_refusal(Operation::Generate, message),
                format,
            );
        }
    };
    let config = match load_routed_provider_config(&options.providers, Operation::Generate) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let path = options.path.clone();
    let output = options.output.clone();
    let value_limits = options.limits.value_limits();
    let ran = with_started_generation_providers(
        config,
        &options.providers,
        move |descriptors, manifests, cancel| {
            let linked = generation_providers(descriptors, manifests)?;
            let mut executor = filament_driver::GenerateDriver::new(linked.registry(), &caller)
                .with_value_limits(value_limits);
            Ok(command::generate_from_path(
                &path,
                output.as_deref(),
                &mut executor,
                &caller,
                RunLimits::default(),
                cancel,
            ))
        },
    );
    let result = match ran {
        Ok(Ok(Ok(Ok(result)))) => result,
        Ok(Ok(Ok(Err(failure)))) => return generate_failure(failure, format),
        Ok(Ok(Err(GenerateSetupError::Internal(message)))) => {
            return CommandResult::failure(Category::InternalFailure, message);
        }
        Ok(Ok(Err(GenerateSetupError::Registration(refusal)))) => {
            return with_format(generate_registration_refusal(&refusal), format);
        }
        Ok(Err(failure)) => return failure.into_result(Operation::Generate),
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    lifecycle_result_with(
        result.outcome.as_json(),
        result.exit_code,
        format,
        "generate",
        generate_text,
    )
}

/// The registry `generate` routes over: the linked set's generation providers
/// plus the admitted descriptors of the configured process providers. The
/// route registers no linked provider of its own.
pub(super) fn generation_providers(
    descriptors: &[fsl_route::BackendDescriptor],
    manifests: &[filament_driver::ProviderManifest],
) -> Result<filament_driver::LinkedProviders<'static>, GenerateSetupError> {
    let mut linked = match filament_driver::linked_set() {
        Ok(linked) => linked.into_generation(),
        Err(error) => {
            return Err(GenerateSetupError::Internal(format!(
                "could not initialize generation registry: {error:?}"
            )));
        }
    };
    let admissions = descriptors.iter().filter_map(|descriptor| {
        manifests
            .iter()
            .find(|manifest| manifest.identity == descriptor.id().as_str())
            .cloned()
            .map(|manifest| (descriptor.clone(), manifest))
    });
    // A configured provider that collides with a built-in registration
    // keeps FSL's typed duplicate-backend refusal (FR-005-AC-4).
    linked
        .register_admitted(admissions)
        .map_err(|refusal| GenerateSetupError::Registration(Box::new(refusal)))?;
    Ok(linked)
}

/// Why the generation registry could not be assembled around the run.
pub(super) enum GenerateSetupError {
    /// A fault in the driver's own registration.
    Internal(String),
    /// A configured provider's registration FSL refused, such as a backend
    /// identity the registry already holds.
    Registration(Box<filament_driver::DriverRefusal>),
}

/// The typed registration refusal as one generate outcome document: the
/// catalog code and cause the driver preserved, exit 20, nothing started.
fn generate_registration_refusal(refusal: &filament_driver::DriverRefusal) -> CommandResult {
    let code = refusal.code();
    let (head, cause) = match code.split_once('/') {
        Some((head, cause)) => (head, Some(cause)),
        None => (code.as_str(), None),
    };
    let message = format!("generation provider registration refused: {code}");
    CommandResult::document(
        OutcomeDocument::new(Operation::Generate, None, Category::Refusal)
            .with_diagnostics(vec![OutcomeDiagnostic::new(cause, head, None, message)]),
    )
}

#[implements("FR-002-AC-28")]
fn generate_failure(failure: command::GenerateRunFailure, format: OutputFormat) -> CommandResult {
    use fsl_package_read::proof::ProofSelectionRefusal;

    let result = match failure {
        command::GenerateRunFailure::Admission(error) => {
            CommandResult::input_refusal(Operation::Generate, error.to_string())
        }
        // The typed read cause renders through FSL's native outcome path,
        // never through a message string.
        command::GenerateRunFailure::InputAdmission(cause) => {
            let error = command::RunError::new(Operation::Generate, *cause, Default::default());
            CommandResult::document(error.outcome_document())
        }
        command::GenerateRunFailure::Stopped(stop) => generate_stopped(stop),
        command::GenerateRunFailure::ProofSelection(ProofSelectionRefusal::Stopped(stop)) => {
            generate_stopped(stop)
        }
        command::GenerateRunFailure::ProofSelection(ProofSelectionRefusal::Allocation(error)) => {
            CommandResult::failure(Category::Incomplete, error.to_string())
        }
        command::GenerateRunFailure::ProofSelection(
            ProofSelectionRefusal::MissingOperationResult(missing),
        ) => match missing_operation_result_diagnostic(&missing) {
            Ok(diagnostic) => CommandResult::document(
                OutcomeDocument::new(Operation::Generate, None, Category::Refusal)
                    .with_diagnostics(vec![diagnostic]),
            ),
            Err(
                error @ (filament_canonical::Error::Limit(_)
                | filament_canonical::Error::Allocation { .. }),
            ) => CommandResult::failure(Category::Incomplete, error.to_string()),
            Err(error) => CommandResult::failure(Category::InternalFailure, error.to_string()),
        },
        command::GenerateRunFailure::ProofSelection(failure) => CommandResult::failure(
            Category::InternalFailure,
            format!("the checked proof selection could not be prepared: {failure}"),
        ),
        command::GenerateRunFailure::PackageItem(error) => match error {
            command::GeneratePackageItemError::Stopped(record) => generate_stopped_record(&record),
            error => CommandResult::failure(
                Category::InternalFailure,
                format!("the generated package item could not be projected: {error}"),
            ),
        },
        command::GenerateRunFailure::OutputExists { path } => CommandResult::input_refusal(
            Operation::Generate,
            format!("the output directory already exists: {}", path.display()),
        ),
        command::GenerateRunFailure::SelectionPlan => CommandResult::failure(
            Category::InternalFailure,
            "the driver returned an invalid generation selection plan".to_owned(),
        ),
        command::GenerateRunFailure::Outcome(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("the generated outcome failed strict readback: {error}"),
        ),
        command::GenerateRunFailure::Settlement(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("the native-generate outcome could not be assembled: {error}"),
        ),
        command::GenerateRunFailure::Encoding(error) => CommandResult::failure(
            Category::InternalFailure,
            format!("the generated outcome could not be encoded: {error}"),
        ),
    };
    with_format(result, format)
}

#[implements("FSpec-FR-610-AC-13")]
fn missing_operation_result_diagnostic(
    missing: &fsl_package_read::proof::MissingOperationResult,
) -> Result<OutcomeDiagnostic, filament_canonical::Error> {
    use filament_canonical::{to_vec, Limits};
    use fsl_replay::OutcomeLocus;
    use serde_json::{json, Map};

    let encode_key = |node| {
        to_vec(node, Limits::new(u64::MAX))
            .map(|bytes| String::from_utf8(bytes).expect("canonical JSON is UTF-8"))
    };
    let declaring = encode_key(missing.declaring.as_ref())?;
    let claim = json!({
        "node": encode_key(missing.claim.as_ref())?,
        "role": missing.occurrence.role.as_wire(),
        "ordinal": missing.occurrence.ordinal,
    });
    Ok(OutcomeDiagnostic::new(
        Some("unsupported-requested-capability"),
        "unsupported_projection",
        Some(OutcomeLocus::Occurrence {
            occurrence: claim.to_string(),
        }),
        missing.to_string(),
    )
    .with_details(Some(Map::from_iter([
        ("reason".to_owned(), json!(format!("{:?}", missing.code()))),
        ("declaring".to_owned(), json!(declaring)),
        ("operation".to_owned(), json!(missing.operation)),
        ("operation_ordinal".to_owned(), json!(missing.ordinal)),
        ("claim_occurrence".to_owned(), claim),
    ]))))
}

fn generate_stopped(stop: filament_exact::Stop) -> CommandResult {
    CommandResult::document(OutcomeDocument::from_stopped(
        Operation::Generate,
        fsl_foundation::diagnostic::Stopped::Kernel(stop),
    ))
}

/// The incomplete outcome of a package item that stopped with the common stop record.
fn generate_stopped_record(record: &fsl_foundation::stop_record::StopRecord) -> CommandResult {
    use fsl_foundation::stop_record::StopCause;
    let document = match record.cause {
        StopCause::Cancelled => OutcomeDocument::from_stopped(
            Operation::Generate,
            fsl_foundation::diagnostic::Stopped::Cancelled(filament_exact::CancelCause::Requested),
        ),
        StopCause::Deadline => OutcomeDocument::from_stopped(
            Operation::Generate,
            fsl_foundation::diagnostic::Stopped::Cancelled(filament_exact::CancelCause::Deadline),
        ),
        _ => {
            let (code, cause) = fsl_replay_base::shared_wire::diagnostic::stop_catalog(record);
            OutcomeDocument::new(Operation::Generate, None, Category::Incomplete).with_diagnostics(
                vec![OutcomeDiagnostic::new(
                    Some(cause),
                    code.as_str(),
                    None,
                    "a bounded operation stopped the generated package item",
                )],
            )
        }
    };
    CommandResult::document(document)
}

#[cfg(test)]
#[path = "commands/generate_stopped_tests.rs"]
mod generate_stopped_tests;

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod provider_message_tests {
    use ix_trace_rs::trace;

    use super::{driver_refusal_message, start_failure_message, CliProviderError};
    use crate::process_provider::{AdapterError, AdmissionFailure};
    use filament_plugin_host::PluginError;

    /// A start failure names the configured path and the operating system's
    /// reason, also beneath captured diagnostics; a refused hello names the
    /// admission refusal. None prints a `Debug` structure.
    #[trace("TC-028", "FR-006-AC-27")]
    #[test]
    fn provider_start_messages_name_the_path_and_reason() {
        let reason = std::io::Error::from_raw_os_error(2);
        let launched: CliProviderError = AdapterError::Start(PluginError::WithDiagnostics {
            cause: Box::new(PluginError::Spawn {
                path: "/missing/provider".into(),
                source: std::io::Error::from_raw_os_error(2),
            }),
            stderr: Vec::new(),
            stderr_truncated: false,
            capture_error: None,
            process_tree_cleanup_failed: false,
            reader_join_failed: false,
            writer_join_failed: false,
        });
        assert_eq!(
            start_failure_message("/missing/provider", &launched),
            format!("process provider `/missing/provider` did not start: {reason}")
        );
        let refused: CliProviderError =
            AdapterError::Start(PluginError::ManifestAdmission(AdmissionFailure::Caller(
                crate::backend_provider::ManifestAdmissionError::ContractIdentity,
            )));
        assert_eq!(
            start_failure_message("/provider", &refused),
            "process provider `/provider` did not register: its hello was refused: \
             the provider's hello does not name contract `filament.backend-provider/v1`"
        );
    }

    /// A driver registration refusal lists FSL's refusals, not a count or
    /// a `Debug` structure.
    #[trace("TC-028", "FR-006-AC-27")]
    #[test]
    fn driver_registration_refusal_lists_each_refusal() {
        let refusal = fsl_route::descriptor_from_manifest(
            fsl_route::Candidate::new(
                fsl_foundation::BackendId::from_wire("fsl.test").expect("backend identity"),
            ),
            fsl_route::ProviderOrigin::Process,
            fsl_route::ProviderParty::ThirdParty,
            [(Some("value-validity"), Some("eventually"))],
            fsl_route::ManifestMembers::default(),
        )
        .expect_err("an unknown mode is refused");
        assert_eq!(
            driver_refusal_message(&filament_driver::DriverRefusal::Registration(vec![refusal])),
            "invalid_capability/unknown-mode: registration of fsl.test refused"
        );
    }
}
