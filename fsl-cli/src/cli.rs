// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parser and command handlers for the user-facing `fsl` binary.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use filament_driver::{
    build_linked_providers, ExecutionEngine, LimitOverrides, ProcessProvider,
    ProcessProviderLimits, ProcessProviderRequest, ProviderResults,
};
use filament_exact::Cancel;
use filament_semantic_value::catalog::Category;
use fsl_analyze::provider::UnusableCounterexample;
use fsl_command::command::{
    self, CommandLimits, ExportSelection, MonitorPreparationLimits, RunLimits,
};
use fsl_command::outcome_format::outcome_document_bytes;
use fsl_cst::format::{format_with_limits, FormatLimits, FormatRefusal};
use fsl_foundation::diagnostic::Code;
use fsl_foundation::diagnostic::Staged;
use fsl_foundation::source::{SourceReadCause, SourceReadError, SourceReadRefusal};
use fsl_foundation::wire_format::WireFormat;
use fsl_foundation::{Setting, SettingLimits, Source, SourceIdentity, UsageCause, UsageRefusal};
use fsl_replay::OutcomeDocument;
use fsl_replay_base::limits::spine_limits::SpineLimits;
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
use fsl_replay_base::outcome::label::Operation;
use fsl_replay_spine::spine::front_end_report::cancelled_diagnostic;
use fsl_replay_spine::spine::{
    check_native_fences, parse, parse_selecting_extensions, CheckLimits, CompileRefusal,
    DependencyInput, NativeFenceRequest, ParseRequest, ProfileCatalogInput,
};
use fsl_semantics_library::library::bundle::ResolvedPackageLimits;
use ix_cli_kit::exit::{caller_exit_code, RESERVED_COMMAND_NOT_FOUND};
use ix_cli_kit::streams::{self, Diagnostics};
use ix_trace_rs::implements;

use crate::extension_set;
use crate::native_text;
use crate::options::{self, Scan, Scanned};
use crate::provider_config::{OptionRefusal, ProviderArguments};
use crate::usage_error::UsageError;

#[path = "cli/commands.rs"]
mod commands;
use commands::{
    analyze, check_source, compile, export, format_source, generate, load_provider_config,
    option_refusal, parse_source, prove, replay, run, source_preflight, with_started_providers,
    GenerateOptions, RequestOptions,
};
#[cfg(test)]
use commands::{read_source, start_providers, ProviderStartFailure, StartedProviders};

/// Pass FSL's category result through the kit without converting it to an `Outcome`.
fn process_exit_code(category: Category) -> ExitCode {
    let result = category_exit_result(category);
    match caller_exit_code(result) {
        Ok(exit_code) => exit_code,
        Err(error) => {
            let fallback = Category::InternalFailure.exit_code();
            emit_diagnostic(
                "ExitMappingFailure",
                &format!(
                    "driver exit mapping rejected result {} (reserved code {}); using fallback code {fallback}.",
                    error.rejected_code, error.reserved_code
                ),
            );
            ExitCode::from(fallback)
        }
    }
}

#[cfg(all(feature = "tc018-test-adapter", not(debug_assertions)))]
compile_error!("the TC-018 test adapter is unavailable in release builds");

/// Return FSL's exit result, with a test-only seam for the reserved-code case.
fn category_exit_result(category: Category) -> u8 {
    #[cfg(all(feature = "tc018-test-adapter", debug_assertions))]
    if std::env::var_os("TC018_CASE").as_deref() == Some(std::ffi::OsStr::new("reserved-exit")) {
        return RESERVED_COMMAND_NOT_FOUND;
    }

    category.exit_code()
}

/// Write a diagnostic to a caller-owned sink without panicking on a closed
/// stderr pipe.
fn write_diagnostic<W: Write>(sink: &mut W, kind: &str, message: &str) -> io::Result<()> {
    streams::Record::error(kind, message).write(Diagnostics::default(), sink)
}

/// Best-effort stderr output; a closed diagnostic pipe must not replace the
/// command's already selected FSL exit result with a panic.
fn emit_diagnostic(kind: &str, message: &str) {
    let mut stderr = io::stderr().lock();
    let _ = write_diagnostic(&mut stderr, kind, message);
}

/// Write command output with one policy for closed pipes and output failures.
fn write_primary_output(bytes: &[u8], description: &str, success: Category) -> Category {
    match streams::write_primary_stdout(bytes) {
        Ok(()) => success,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => success,
        Err(error) => {
            emit_diagnostic(
                "OutputFailure",
                &format!("OutputFailure: could not write {description}: {error}"),
            );
            Category::InternalFailure
        }
    }
}

fn version_exit_code() -> ExitCode {
    if category_exit_result(Category::Success) == RESERVED_COMMAND_NOT_FOUND {
        return process_exit_code(Category::Success);
    }

    let version = concat!(
        env!("CARGO_PKG_VERSION"),
        "\nFSL revision: ",
        env!("FSL_PINNED_REVISION"),
        "\n"
    );
    process_exit_code(write_primary_output(
        version.as_bytes(),
        "package version",
        Category::Success,
    ))
}

fn help_exit_code() -> ExitCode {
    if category_exit_result(Category::Success) == RESERVED_COMMAND_NOT_FOUND {
        return process_exit_code(Category::Success);
    }

    let commands: Vec<(&str, &str)> = Verb::ALL
        .into_iter()
        .map(|verb| (verb.name(), verb.help_description()))
        .collect();
    let help = options::root_help(options::table(), &commands);
    process_exit_code(write_primary_output(
        help.as_bytes(),
        "root help",
        Category::Success,
    ))
}

/// Output selector for FSL ADR-029's CLI grammar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum OutputFormat {
    #[default]
    Text,
    Json,
}

/// Dispatch selector for verbs specified by FSL ADR-029.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Verb {
    Parse,
    Format,
    Check,
    Compile,
    Run,
    Export,
    Analyze,
    Monitor,
    Prove,
    Replay,
    Generate,
    Inspect,
    Version,
}

impl Verb {
    const ALL: [Self; 13] = [
        Self::Parse,
        Self::Format,
        Self::Check,
        Self::Compile,
        Self::Run,
        Self::Export,
        Self::Analyze,
        Self::Monitor,
        Self::Prove,
        Self::Replay,
        Self::Generate,
        Self::Inspect,
        Self::Version,
    ];

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|verb| verb.name() == value)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Parse => "parse",
            Self::Format => "format",
            Self::Check => "check",
            Self::Compile => "compile",
            Self::Run => "run",
            Self::Export => "export",
            Self::Analyze => "analyze",
            Self::Monitor => "monitor",
            Self::Prove => "prove",
            Self::Replay => "replay",
            Self::Generate => "generate",
            Self::Inspect => "inspect",
            Self::Version => "version",
        }
    }

    /// The outcome operation the verb runs; `version` writes no outcome
    /// document, so it has none.
    fn operation(self) -> Option<Operation> {
        Some(match self {
            Self::Version => return None,
            Self::Parse => Operation::Parse,
            Self::Format => Operation::Format,
            Self::Check => Operation::Check,
            Self::Compile => Operation::Package,
            Self::Run => Operation::Execute,
            Self::Export => Operation::Export,
            Self::Analyze => Operation::Analyze,
            Self::Monitor => Operation::Monitor,
            Self::Prove => Operation::Prove,
            Self::Replay => Operation::Replay,
            Self::Generate => Operation::Generate,
            Self::Inspect => Operation::Inspect,
        })
    }

    #[implements("FR-002-AC-32")]
    fn help_description(self) -> &'static str {
        match self {
            Self::Parse => {
                "Parses a source file and reports its outcome; needs <authority> <identity> <source-path>. Output is text by default; --format json selects JSON."
            }
            Self::Format => {
                "Writes a source file reformatted; needs <authority> <identity> <source-path>."
            }
            Self::Check => {
                "Checks a source file and reports its diagnostics; needs <source-path>, and --model for each import. Use --fences for named artifacts. Output is text by default; --format json selects JSON."
            }
            Self::Compile => {
                "Checks a native-compile/1 request file and builds its package; needs <request-file>, --output writes the package. Output is text by default; --format json selects JSON."
            }
            Self::Run => {
                "Runs a native-run/1 request file; needs <request-file>. Output is text by default; --format json selects JSON."
            }
            Self::Analyze => {
                "Executes a native-analyze/1 request, or analyzes a Quire flow report with --flow-report; --format json or text."
            }
            Self::Monitor => {
                "Executes a native-monitor/1 request over a record stream; --format json or text."
            }
            Self::Export => "Executes an export request; --output names its target file.",
            Self::Replay => {
                "Executes a native-replay/1 or retained native-frame-replay/1 request; --format json or text."
            }
            Self::Generate => {
                "Executes a native-generate/1 request and returns typed per-item generation results; --output names the artifact directory."
            }
            Self::Inspect => "Verifies a checked-package handoff; --handoff names its directory.",
            Self::Version => {
                "Writes the build inventory of editions, profiles, families, features and linked consumers; --kind selects one list. Output is text by default; --format json selects JSON."
            }
            Self::Prove => "Executes a native-prove/1 request; --format json or text.",
        }
    }
}

#[derive(Debug)]
enum Invocation {
    Help,
    Version,
    /// A refusal of the root `--format` option on a recognized verb. The
    /// output mode is text for its own refusal (FR-002).
    Refused {
        verb: Verb,
        error: UsageError,
    },
    Operation {
        verb: Verb,
        format: OutputFormat,
        raw_arguments: Vec<OsString>,
    },
}

/// The operands of `fsl export` (FSpec FR-817).
struct ExportOptions {
    output: Option<PathBuf>,
    request: PathBuf,
    selection: ExportSelection,
    limits: LimitOverrides,
}

impl ExportOptions {
    fn from_scanned(scanned: &Scanned) -> Result<Self, UsageError> {
        let output = scanned.value(options::OUTPUT).map(PathBuf::from);
        let evidence = scanned.value(options::EVIDENCE).map(PathBuf::from);
        let limit_operands = limit_operands(scanned)?;
        let usage = entry_usage(Verb::Export);
        let request = match (scanned.positionals.as_slice(), evidence.as_ref()) {
            ([request], None) => (PathBuf::from(request), ExportSelection::Ordinary),
            ([], Some(path)) => (path.clone(), ExportSelection::Evidence),
            ([], None) => return Err(usage.into()),
            (_, Some(_)) => {
                return Err(format!(
                    "{} cannot be combined with a request file",
                    options::EVIDENCE
                )
                .into());
            }
            (_, None) => return Err(usage.into()),
        };
        if evidence.is_some() && output.is_some() {
            return Err(format!(
                "{} cannot be combined with {}",
                options::EVIDENCE,
                options::OUTPUT
            )
            .into());
        }
        let (request, selection) = request;
        let limits = LimitOverrides::parse(&limit_operands).map_err(|error| {
            UsageError::new(limit_usage_message(
                &error,
                "export",
                &export_setting_names(),
            ))
        })?;
        Ok(Self {
            output,
            request,
            selection,
            limits,
        })
    }
}

/// The usage refusal text of `verb`'s table entry.
fn entry_usage(verb: Verb) -> String {
    options::entry(verb.name()).map_or_else(String::new, options::VerbEntry::usage_refusal)
}

/// Each `<identity>=<file>` operand of `option` (FSL FR-866): split at the first
/// `=`, refused when it has no `=`, an empty identity or path, or repeats an
/// identity, before any file is read.
fn identity_operands(
    scanned: &Scanned,
    option: &str,
) -> Result<Vec<(String, PathBuf)>, UsageError> {
    let mut selections: Vec<(String, PathBuf)> = Vec::new();
    for value in scanned.values(option) {
        let operand = value.to_string_lossy();
        let (identity, file) = match value.to_str().and_then(|text| text.split_once('=')) {
            Some((identity, file)) if !identity.is_empty() && !file.is_empty() => (identity, file),
            _ => {
                return Err(
                    format!("{option} operand `{operand}` must be <identity>=<file>").into(),
                );
            }
        };
        if selections.iter().any(|(given, _)| given == identity) {
            return Err(format!("{option} names the identity `{identity}` more than once").into());
        }
        selections.push((identity.to_owned(), PathBuf::from(file)));
    }
    Ok(selections)
}

/// Each `--limit` operand, as UTF-8 text, in the order given.
fn limit_operands(scanned: &Scanned) -> Result<Vec<String>, UsageError> {
    scanned
        .values(options::LIMIT)
        .map(|value| {
            value
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| UsageError::new(format!("{} requires name=value", options::LIMIT)))
        })
        .collect()
}

/// Parse the root command surface defined by FSL ADR-029.
fn resolve_invocation(arguments: &[OsString]) -> Result<Invocation, UsageError> {
    let verb = arguments
        .first()
        .and_then(|command| command.to_str())
        .and_then(Verb::parse);
    match parse_invocation(arguments) {
        Err(message) => match verb {
            Some(verb) => Ok(Invocation::Refused {
                verb,
                error: UsageError::new(message),
            }),
            None => Err(UsageError::new(message)),
        },
        ok => ok.map_err(UsageError::new),
    }
}

/// The refusal for a first argument that names no verb: the nearest verb when
/// it looks like a typo, every verb, and where the full help is.
#[implements("FR-002-AC-31")]
#[implements("FR-002-AC-33")]
fn unknown_verb(command: &str) -> String {
    let mut message = format!("unknown verb `{command}`");
    let near = (!command.starts_with('-'))
        .then(|| options::nearest(command, Verb::ALL.into_iter().map(Verb::name)))
        .flatten();
    if let Some(near) = near {
        message.push_str(&format!("; did you mean `{near}`"));
    }
    let names: Vec<&str> = Verb::ALL.into_iter().map(Verb::name).collect();
    message.push_str(&format!(
        "; verbs are {}; run `fsl --help` for usage",
        names.join(", ")
    ));
    message
}

/// `fsl help <verb>`: the verb's help, as `fsl <verb> --help` writes it.
fn help_word_invocation(arguments: &[OsString]) -> Result<Invocation, UsageError> {
    let Some(argument) = arguments.get(1) else {
        return Ok(Invocation::Help);
    };
    let text = argument
        .to_str()
        .ok_or_else(|| "command must be valid UTF-8".to_owned())?;
    if options::HELP_OPTIONS.contains(&text) {
        return Ok(Invocation::Help);
    }
    match Verb::parse(text) {
        Some(verb) if arguments.len() == 2 => Ok(Invocation::Operation {
            verb,
            format: OutputFormat::Text,
            raw_arguments: vec![OsString::from(options::HELP_OPTIONS[0])],
        }),
        Some(_) => Err("help takes at most one verb".into()),
        None => Err(unknown_verb(text).into()),
    }
}

fn parse_invocation(arguments: &[OsString]) -> Result<Invocation, UsageError> {
    let Some(command) = arguments.first() else {
        return Ok(Invocation::Help);
    };
    let command = command
        .to_str()
        .ok_or_else(|| "command must be valid UTF-8".to_owned())?;
    if options::HELP_OPTIONS.contains(&command) {
        return Ok(Invocation::Help);
    }
    if command == options::HELP_WORD {
        return help_word_invocation(arguments);
    }
    if options::VERSION_OPTIONS.contains(&command) {
        return Ok(Invocation::Version);
    }
    let verb = Verb::parse(command).ok_or_else(|| UsageError::new(unknown_verb(command)))?;
    let mut format = OutputFormat::Text;
    let mut format_given = false;
    let mut index = 1;
    while index < arguments.len() {
        if arguments[index] == options::FORMAT {
            if format_given {
                let usage = options::entry(verb.name())
                    .map(options::VerbEntry::usage_refusal)
                    .unwrap_or_else(|| format!("usage: fsl {}", verb.name()));
                return Err(
                    format!("{} may be supplied only once; {usage}", options::FORMAT).into(),
                );
            }
            format_given = true;
            index += 1;
            let value = arguments
                .get(index)
                .and_then(|value| value.to_str())
                .ok_or_else(|| format!("{} requires text or json", options::FORMAT))?;
            format = match value {
                "text" => OutputFormat::Text,
                "json" => OutputFormat::Json,
                other => {
                    return Err(format!(
                        "unknown output format `{other}` ({} accepts text or json)",
                        options::FORMAT
                    )
                    .into());
                }
            };
        }
        // Operation-specific options pass through untouched for later handlers.
        index += 1;
    }
    Ok(Invocation::Operation {
        verb,
        format,
        raw_arguments: arguments[1..].to_vec(),
    })
}

/// The operands of `fsl inspect` (FSpec FR-301): `--handoff <directory>`.
struct InspectOptions {
    handoff: PathBuf,
}

impl InspectOptions {
    /// Apply FR-002-AC-23's operand shape: `--handoff` takes its directory
    /// and no other operand; without `--handoff` the form is refused
    /// (FR-029-AC-3).
    #[implements("FR-029-AC-3")]
    fn from_scanned(scanned: &Scanned) -> Result<Self, UsageError> {
        let Some(handoff) = scanned.value(options::HANDOFF).map(PathBuf::from) else {
            return Err(format!("inspect requires {} <directory>", options::HANDOFF).into());
        };
        if let Some(extra) = scanned.positionals.first() {
            return Err(format!(
                "unexpected operand `{}` after {} <directory>",
                extra.to_string_lossy(),
                options::HANDOFF
            )
            .into());
        }
        Ok(Self { handoff })
    }
}

/// Write the document FSL's `inspect_handoff` returns for the directory
/// exactly as the caller gave it (FSL FR-665).
#[implements("FR-029-AC-1")]
#[implements("FR-029-AC-2")]
#[implements("FR-029-AC-4")]
fn inspect(options: &InspectOptions, format: OutputFormat) -> CommandResult {
    with_format(
        CommandResult::document(command::inspect_handoff(&options.handoff)),
        format,
    )
}

struct RunOptions {
    path: PathBuf,
    intake_limits: RunLimits,
    limits: LimitOverrides,
    engine: ExecutionEngine,
    clocks: Option<PathBuf>,
    /// `--stop-at-step` (FR-002-AC-45): the diagnostic stop FSL injects before this dispatch.
    stop_at_step: Option<filament_eval::StopAtStep>,
    /// `--provider-config` and `--provider-limit` (FSL FR-287; FR-006).
    providers: crate::provider_config::ProviderArguments,
}

type CliProviderError = crate::process_provider::AdapterError<
    crate::backend_provider::ManifestAdmissionError,
    String,
    serde_json::Value,
>;
pub(crate) type CliProviderEncode =
    for<'a> fn(ProcessProviderRequest<'a>) -> Result<crate::backend_provider::RequestStage, String>;
pub(crate) type CliProviderValidate =
    fn(&crate::backend_provider::ManifestStage, &serde_json::Value) -> Result<(), String>;
pub(crate) type CliProviderConvert =
    fn(
        serde_json::Value,
        &fsl_foundation::BackendId,
    )
        -> Result<ProviderResults<crate::process_provider::ProcessProviderOutcome, String>, String>;
pub(crate) type CliProviderSession = crate::process_provider::HostProcessSession<
    crate::backend_provider::ManifestStage,
    crate::backend_provider::RequestStage,
    serde_json::Value,
    serde_json::Value,
    crate::backend_provider::ManifestAdmissionError,
    String,
    crate::process_provider::ProcessProviderOutcome,
    String,
    CliProviderEncode,
    CliProviderValidate,
    CliProviderConvert,
>;

struct CompileOptions {
    path: PathBuf,
    clocks: Option<PathBuf>,
    output: Option<PathBuf>,
    limits: LimitOverrides,
}

struct CheckOptions {
    path: String,
    source_identity: Option<SourceIdentity>,
    markdown: bool,
    /// Each `--model <identity>=<file>` (FSL FR-866), in option order.
    model: Vec<(String, PathBuf)>,
    libraries: Vec<(String, PathBuf)>,
    dependent_bytes: usize,
    limits: LimitOverrides,
    /// The `--integer-division <law>` value, unread until the check runs
    /// (FSL FR-767).
    integer_division: Option<String>,
    /// `--extensions <file>` (FSpec FR-562).
    extensions: Option<PathBuf>,
}

/// The integer-division law `value` names, admitted as FSL FR-767 states:
/// exactly `euclidean`, `floor` or `truncating`; any other value refuses
/// `unknown_profile`/`unsupported-selection` naming `source` and the value.
fn admit_integer_division_law(
    value: &str,
    source: &str,
) -> Result<filament_checked::integer_division::AdmittedIntegerDivision, Box<CommandResult>> {
    use fsl_semantics_value::value::DefinitionRole;
    let role = match value {
        "euclidean" => DefinitionRole::IntegerDivisionEuclidean,
        "floor" => DefinitionRole::IntegerDivisionFloor,
        "truncating" => DefinitionRole::IntegerDivisionTruncating,
        _ => {
            let message = format!(
                "integer-division law `{value}` supplied by `{source}` is not one of \
                 `euclidean`, `floor`, `truncating`"
            );
            return Err(Box::new(
                CommandResult::document(
                    OutcomeDocument::new(Operation::Check, None, Code::UnknownProfile.category())
                        .with_diagnostics(vec![OutcomeDiagnostic::new(
                            Some("unsupported-selection"),
                            Code::UnknownProfile.as_str(),
                            None,
                            message.clone(),
                        )]),
                )
                .with_diagnostic(message),
            ));
        }
    };
    fsl_semantics_check::check::admit_integer_division(&[role.reference()], None).map_err(
        |refusal| {
            Box::new(CommandResult::failure(
                Category::InternalFailure,
                format!("FSL did not admit its own `{value}` integer-division law: {refusal:?}"),
            ))
        },
    )
}

struct SourceOptions {
    source: SourceIdentity,
    path: PathBuf,
    limits: LimitOverrides,
    /// `parse --extensions <file>` (FSpec FR-562).
    extensions: Option<PathBuf>,
}

impl SourceOptions {
    fn from_scanned(verb: Verb, scanned: &Scanned) -> Result<Self, UsageError> {
        let limit_operands = limit_operands(scanned)?;
        let extensions = scanned.value(options::EXTENSIONS).map(PathBuf::from);
        let [authority, identity, path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(verb).into());
        };
        let authority = authority
            .to_str()
            .ok_or_else(|| format!("{} authority label must be valid UTF-8", verb.name()))?;
        let identity = identity
            .to_str()
            .ok_or_else(|| format!("{} identity label must be valid UTF-8", verb.name()))?;
        let cst_limits = fsl_cst::SyntaxLimits::default();
        let mut accepted_bounds = cst_limits.bounds();
        if verb == Verb::Format {
            accepted_bounds.extend(FormatLimits::default().bounds());
        }
        let limits = parse_frontend_limit_operands_with_bounds(
            &limit_operands,
            verb.name(),
            accepted_bounds,
        )?;
        match verb {
            Verb::Parse => {
                let mut cst_limits = cst_limits;
                limits
                    .apply_to_limits(&mut cst_limits, "parse")
                    .map_err(|error| error.message_for("parse"))?;
            }
            Verb::Format => {
                let mut cst_limits = cst_limits;
                let mut format_limits = FormatLimits::default();
                limits
                    .apply_to_setting_group(&mut [&mut cst_limits, &mut format_limits], "format")
                    .map_err(|error| error.message_for("format"))?;
            }
            _ => {}
        }
        Ok(Self {
            source: SourceIdentity::new(authority, identity),
            path: PathBuf::from(path),
            limits,
            extensions,
        })
    }
}

impl CompileOptions {
    fn from_scanned(scanned: &Scanned) -> Result<Self, UsageError> {
        let clocks = scanned.value(options::CLOCKS).map(PathBuf::from);
        let output = scanned.value(options::OUTPUT).map(PathBuf::from);
        let limit_operands = limit_operands(scanned)?;
        let [path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(Verb::Compile).into());
        };
        let limits =
            parse_frontend_limit_operands(&limit_operands, "compile", &SpineLimits::default())?;
        Ok(Self {
            path: PathBuf::from(path),
            clocks,
            output,
            limits,
        })
    }
}

/// The inventory form has no source, extension, or limit operands. Check
/// every argument before the shared command opens the first artifact.
#[implements("FR-002-AC-34")]
fn check_fence_inventory(scanned: &Scanned) -> CommandResult {
    let usage = || CommandResult::input_refusal(Operation::Check, entry_usage(Verb::Check));
    if !scanned.has(options::FENCES)
        || scanned
            .options
            .iter()
            .any(|(name, _)| *name != options::FORMAT && !options::FENCE_OPTIONS.contains(name))
    {
        return usage();
    }
    fn operand(value: &OsString) -> Option<&str> {
        value.to_str().filter(|text| !text.is_empty())
    }
    let (Some(root), Some(alias), Some(modules), Some(artifacts)) = (
        scanned.value(options::ROOT).and_then(operand),
        scanned.value(options::ALIAS).and_then(operand),
        scanned
            .values(options::MODULE_ROOT)
            .map(operand)
            .collect::<Option<Vec<_>>>(),
        scanned
            .positionals
            .iter()
            .map(operand)
            .collect::<Option<Vec<_>>>(),
    ) else {
        return usage();
    };
    let output = match scanned.value(options::OUTPUT) {
        Some(value) => match operand(value) {
            Some(output) => Some(output),
            None => return usage(),
        },
        None => None,
    };
    let checked = match command::check_fences(Path::new("."), root, alias, &modules, &artifacts) {
        Ok(result) => {
            let sources = fsl_command::render_sources(result.sources());
            match result.outcome {
                Some(outcome) => CommandResult::document(outcome).with_sources(sources),
                None => CommandResult::failure(Category::InternalFailure, "missing fence outcome"),
            }
        }
        Err(cause) => CommandResult::document(
            command::RunError::new(
                Operation::CheckFences,
                cause,
                fsl_command::Sources::default(),
            )
            .outcome_document(),
        ),
    };
    // The answer is the plain check's; the package is written only when it succeeded.
    match output {
        Some(output) if checked.category == Category::Success => {
            commands::write_fence_package(root, alias, &modules, &artifacts, output)
                .unwrap_or(checked)
        }
        _ => checked,
    }
}

impl CheckOptions {
    fn from_scanned(scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let markdown = scanned.has(options::MARKDOWN);
        let integer_division = scanned
            .value(options::INTEGER_DIVISION)
            .map(|law| {
                law.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{} requires a law", options::INTEGER_DIVISION))
            })
            .transpose()?;
        let model = identity_operands(scanned, options::MODEL)?;
        let extensions = scanned.value(options::EXTENSIONS).map(PathBuf::from);
        let libraries = identity_operands(scanned, options::LIBRARY)?;
        let dependent_bytes = match scanned.value(options::DEPENDENT_BYTES) {
            Some(value) => value
                .to_str()
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| {
                    format!(
                        "{} requires a non-negative byte count",
                        options::DEPENDENT_BYTES
                    )
                })?,
            None => RunLimits::default().dependent_bytes,
        };
        let limit_operands = limit_operands(scanned)?;
        let positionals = scanned
            .positionals
            .iter()
            .map(|value| {
                value
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "check arguments must be valid UTF-8".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (source_identity, path) = match positionals.as_slice() {
            [path] => (None, path.clone()),
            [authority, identity, path] => {
                (Some(SourceIdentity::new(authority, identity)), path.clone())
            }
            _ => return Err(entry_usage(Verb::Check).into()),
        };
        if markdown && source_identity.is_none() {
            return Err(entry_usage(Verb::Check).into());
        }
        let limits =
            parse_frontend_limit_operands(&limit_operands, "check", &SpineLimits::default())?;
        Ok(Self {
            path,
            source_identity,
            markdown,
            model,
            libraries,
            dependent_bytes,
            limits,
            integer_division,
            extensions,
        })
    }
}

fn parse_frontend_limit_operands(
    operands: &[String],
    verb: &str,
    bounds: &impl SettingLimits,
) -> Result<LimitOverrides, UsageError> {
    parse_frontend_limit_operands_with_bounds(operands, verb, bounds.bounds())
}

fn parse_frontend_limit_operands_with_bounds(
    operands: &[String],
    verb: &str,
    bounds: Vec<(Setting, u64)>,
) -> Result<LimitOverrides, UsageError> {
    LimitOverrides::parse(operands).map_err(|error| {
        UsageError::new({
            let accepted: Vec<&str> = bounds.iter().map(|(setting, _)| setting.name()).collect();
            limit_usage_message(&error, verb, &accepted)
        })
    })
}

fn accepted_frontend_limit_settings(bounds: &impl SettingLimits) -> String {
    let names: Vec<&str> = bounds
        .bounds()
        .into_iter()
        .map(|(setting, _)| setting.name())
        .collect();
    grouped_settings(&names)
}

/// Setting names grouped by stage, `s1 (input_bytes, tokens); s3 (nodes)`, so a
/// long list reads as a few short ones.
fn grouped_settings(names: &[&str]) -> String {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for name in names {
        let (stage, setting) = name.split_once('.').unwrap_or(("", name));
        match groups.iter_mut().find(|(group, _)| *group == stage) {
            Some((_, members)) => members.push(setting),
            None => groups.push((stage, vec![setting])),
        }
    }
    groups
        .iter()
        .map(|(stage, members)| format!("{stage} ({})", members.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The refusal text of a `--limit` operand FSL refused. An unknown setting
/// names the stage-grouped settings `verb` accepts once, not FSL's flat list of
/// every setting; a verb that accepts none says so.
fn limit_usage_message(error: &UsageRefusal, verb: &str, accepted: &[&str]) -> String {
    if error.cause != UsageCause::UnknownSetting {
        return error.to_string();
    }
    if accepted.is_empty() {
        return format!(
            "`--limit {}` names no setting, and {verb} accepts no --limit settings",
            error.operand
        );
    }
    format!(
        "`--limit {}` names no setting; a setting is <stage>.<name>, and the settings are {}",
        error.operand,
        grouped_settings(accepted)
    )
}

/// The names of the settings `limits` carries.
fn setting_names(limits: &impl SettingLimits) -> Vec<&'static str> {
    limits
        .bounds()
        .into_iter()
        .map(|(setting, _)| setting.name())
        .collect()
}

/// The settings `fsl export` takes: the spine bounds and the `export.*` settings.
fn export_setting_names() -> Vec<&'static str> {
    let mut names = setting_names(&SpineLimits::default());
    names.extend(
        Setting::ALL
            .iter()
            .map(|setting| setting.name())
            .filter(|name| name.starts_with("export.")),
    );
    names
}

/// The verb-wide settings union, shared by usage and coarse forwarding.
/// FSL admits the overrides again against the actual request route.
#[implements("FR-002-AC-31", "FR-004-AC-12")]
fn run_setting_names(engine: ExecutionEngine) -> Vec<&'static str> {
    use command::RunRoute;

    let mut names = BTreeSet::new();
    for route in [
        RunRoute::Synthesis,
        RunRoute::ValueSynthesis,
        RunRoute::PlanSynthesis,
        RunRoute::PackageSynthesis,
        RunRoute::ModelBasedTest,
        RunRoute::RefinementTransfer,
        RunRoute::Monitor,
        RunRoute::Replay,
        RunRoute::PackageCall,
        RunRoute::Clause,
        RunRoute::PackageClause,
        RunRoute::TlLowering,
        RunRoute::PackageTlLowering,
        RunRoute::Items,
        RunRoute::ValueInvariants,
        RunRoute::VerificationPlan,
        RunRoute::Export,
        RunRoute::PackageExport,
        RunRoute::ExportEvidence,
        RunRoute::CheckArgv,
    ] {
        names.extend(command::accepted_settings(route));
    }
    // Clause and PackageCall already cover Call's ordinary settings. Call
    // adds preparation, which only the JIT source-call engine can apply.
    if engine == ExecutionEngine::Jit {
        names.extend(command::accepted_settings(RunRoute::Call));
    }
    names.into_iter().map(Setting::name).collect()
}

/// The settings an `analyze`, `prove`, `monitor` or `replay` run takes from a caller:
/// the stage settings FSL's `CommandLimits` exposes for the operation
/// (FSL FR-255 "Lifecycle caller-limit coverage") and the value-limit
/// settings every operation exposes.
fn command_setting_names(base: &CommandLimits) -> Vec<&'static str> {
    let mut names = setting_names(base)
        .into_iter()
        .filter(|name| *name != Setting::MonitorPreparationSteps.name())
        .collect::<Vec<_>>();
    names.extend(
        Setting::ALL
            .iter()
            .map(|setting| setting.name())
            .filter(|name| name.starts_with("value.")),
    );
    names
}

/// The `CommandLimits` of `verb` before any caller setting: the monitor's
/// plan preparation starts at the driver's published defaults (FR-003).
#[implements("FR-003-AC-1")]
fn base_command_limits(verb: Verb) -> CommandLimits {
    match verb {
        Verb::Monitor => CommandLimits::monitor(MONITOR_PREPARATION_DEFAULTS),
        Verb::Replay => CommandLimits::replay(),
        Verb::Prove => CommandLimits::prove(),
        Verb::Generate => CommandLimits::generate(),
        _ => CommandLimits::analyze(),
    }
}

/// The monitor plan preparation allowances `fsl monitor` starts from
/// (FR-003-AC-13). FSL carries these bounds and the driver enforces them;
/// work bound stays unlimited because work counting is outside the request
/// stop contract.
const MONITOR_PREPARATION_DEFAULTS: MonitorPreparationLimits = MonitorPreparationLimits {
    work: u64::MAX,
    storage: 268_435_456,
};

/// Apply each `--limit` setting to `base` through FSL's `CommandLimits::set`
/// (FR-003-AC-12), refusing a recognized setting the operation does not
/// expose before preparation begins.
fn apply_command_limits(
    overrides: &LimitOverrides,
    mut base: CommandLimits,
) -> Result<CommandLimits, UsageError> {
    let operation = base.operation().name();
    for (name, value) in overrides.values() {
        if *name == Setting::MonitorPreparationSteps || base.set(*name, *value).is_err() {
            let accepted = grouped_settings(&command_setting_names(&base));
            return Err(format!(
                "{}; settings this command accepts, by stage: {accepted}",
                filament_driver::LimitError::OperationUnavailable {
                    setting: *name,
                    operation,
                }
                .message_for(operation)
            )
            .into());
        }
    }
    Ok(base)
}

fn apply_frontend_limits(
    overrides: &LimitOverrides,
    bounds: &mut impl SettingLimits,
    operation: &'static str,
) -> Result<(), UsageError> {
    overrides
        .apply_to_limits(bounds, operation)
        .map_err(|error| {
            let accepted = accepted_frontend_limit_settings(bounds);
            UsageError::new(format!(
                "{}; settings this command accepts, by stage: {accepted}",
                error.message_for(operation)
            ))
        })
}

fn apply_export_limits(
    overrides: &LimitOverrides,
    limits: &mut SpineLimits,
) -> Result<(), UsageError> {
    overrides.apply_to_export(limits).map_err(|error| {
        let accepted = grouped_settings(&export_setting_names());
        UsageError::new(format!(
            "{}; settings this command accepts, by stage: {accepted}",
            error.message_for("export")
        ))
    })
}

/// Carry only the caller-named settings into FSL's request override maps.
#[implements("FR-003-AC-12")]
fn request_override_maps(overrides: &LimitOverrides) -> BTreeMap<Setting, u64> {
    overrides.values().iter().copied().collect()
}

impl RunOptions {
    #[implements("FR-004-AC-1", "FR-004-AC-2", "FR-004-AC-12")]
    #[implements("FR-002-AC-31")]
    #[implements("FR-002-AC-45")]
    fn from_scanned(scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let mut intake_limits = RunLimits::default();
        for (name, slot) in [
            (options::REQUEST_BYTES, &mut intake_limits.request_bytes),
            (options::DEPENDENT_BYTES, &mut intake_limits.dependent_bytes),
        ] {
            if let Some(value) = scanned.value(name) {
                *slot = value
                    .to_str()
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or_else(|| format!("{name} requires a non-negative byte count"))?;
            }
        }
        let limit_operands = limit_operands(scanned)?;
        let engine = match scanned.value(options::ENGINE) {
            Some(value) => {
                let value = value.to_str().ok_or_else(|| {
                    format!("{} requires interpreter, aot, or jit", options::ENGINE)
                })?;
                ExecutionEngine::parse(value)?
            }
            None => ExecutionEngine::default(),
        };
        let clocks = scanned.value(options::CLOCKS).map(PathBuf::from);
        let stop_at_step = scanned
            .value(options::STOP_AT_STEP)
            .map(|value| {
                value
                    .to_str()
                    .and_then(|value| value.parse::<std::num::NonZeroU64>().ok())
                    .map(|step| filament_eval::StopAtStep {
                        step,
                        cause: filament_exact::CancelCause::Requested,
                    })
                    .ok_or_else(|| {
                        format!("{} requires a positive step number", options::STOP_AT_STEP)
                    })
            })
            .transpose()?;
        let mut providers = crate::provider_config::ProviderArguments::default();
        providers.take_all(scanned)?;
        let [path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(Verb::Run).into());
        };
        Ok(Self {
            path: PathBuf::from(path),
            intake_limits,
            limits: LimitOverrides::parse(&limit_operands)
                .map_err(|error| limit_usage_message(&error, "run", &run_setting_names(engine)))?,
            engine,
            clocks,
            stop_at_step,
            providers,
        })
    }
}

/// Ownership of a recognized command's output streams.
#[derive(Clone, Copy, Eq, PartialEq)]
enum CommandOutput {
    Primary,
    ConfigurationPreflight,
}

/// One command's FSL category, optional outcome document, and diagnostic.
struct CommandResult {
    category: Category,
    document: Option<OutcomeDocument>,
    /// Canonical FSL bytes from a borrowed non-Clone outcome document.
    document_bytes: Option<String>,
    diagnostic: Option<String>,
    diagnostic_on_stderr: bool,
    output: CommandOutput,
    text_output: Option<String>,
    /// The FSL FR-621 `analyze` document, written in machine mode in place
    /// of `document`.
    analyze_document: Option<serde_json::Value>,
    /// The admitted sources the command read, for locating text diagnostics (FR-865).
    render_sources: Option<fsl_inspect::RenderSources>,
    /// The command wrote its result as a stream already (monitor), so a
    /// non-success category with no document is its verdict, not a lost result.
    streamed: bool,
    /// A retained-frame deadline kept alive through final serialization and
    /// the last cancellation check immediately before publication.
    publication_deadline: Option<PublicationDeadline>,
}

struct PublicationDeadline {
    guard: crate::signals::DeadlineGuard,
    path: PathBuf,
    // Keep the reporting registration active until the result is serialized
    // and its last pre-publication cancellation poll has completed.
    _session: crate::signals::ActiveSession,
}

impl CommandResult {
    fn document(document: OutcomeDocument) -> Self {
        Self {
            category: document.category(),
            document: Some(document),
            document_bytes: None,
            diagnostic: None,
            diagnostic_on_stderr: false,
            output: CommandOutput::Primary,
            text_output: None,
            analyze_document: None,
            render_sources: None,
            streamed: false,
            publication_deadline: None,
        }
    }

    fn failure(category: Category, message: impl Into<String>) -> Self {
        Self {
            category,
            document: None,
            document_bytes: None,
            diagnostic: Some(message.into()),
            diagnostic_on_stderr: true,
            output: CommandOutput::Primary,
            text_output: None,
            analyze_document: None,
            render_sources: None,
            streamed: false,
            publication_deadline: None,
        }
    }

    /// A successful result whose only output is `text` on stdout in every
    /// output format, such as a verb's help.
    fn plain(text: String) -> Self {
        Self {
            category: Category::Success,
            document: None,
            document_bytes: None,
            diagnostic: None,
            diagnostic_on_stderr: false,
            output: CommandOutput::Primary,
            text_output: Some(text),
            analyze_document: None,
            render_sources: None,
            streamed: false,
            publication_deadline: None,
        }
    }

    fn formatted(document: OutcomeDocument, text_output: Option<String>) -> Self {
        Self {
            category: document.category(),
            document: Some(document),
            document_bytes: None,
            diagnostic: None,
            diagnostic_on_stderr: false,
            output: CommandOutput::Primary,
            text_output,
            analyze_document: None,
            render_sources: None,
            streamed: false,
            publication_deadline: None,
        }
    }

    /// An input refusal raised before FSL runs, recorded with FSL's native code.
    fn input_refusal(operation: Operation, message: impl Into<String>) -> Self {
        let mut result = Self::catalog_failure_for(operation, Code::InvalidRequest, message);
        result.diagnostic_on_stderr = true;
        result
    }

    /// An input refusal that names the format of a request no verb route reads:
    /// `invalid-request` with cause `unknown-format`, raised before any
    /// provider or backend starts.
    fn unknown_format_refusal(operation: Operation, message: impl Into<String>) -> Self {
        let message = message.into();
        let mut result = Self::document(
            OutcomeDocument::new(operation, None, Code::InvalidRequest.category())
                .with_diagnostics(vec![OutcomeDiagnostic::new(
                    Some("unknown-format"),
                    Code::InvalidRequest.as_str(),
                    None,
                    message.clone(),
                )]),
        )
        .with_diagnostic(message);
        result.diagnostic_on_stderr = true;
        result
    }

    fn catalog_failure_for(operation: Operation, code: Code, message: impl Into<String>) -> Self {
        let message = message.into();
        Self::document(
            OutcomeDocument::new(operation, None, code.category()).with_diagnostics(vec![
                OutcomeDiagnostic::new(None, code.as_str(), None, message.clone()),
            ]),
        )
        .with_diagnostic(message)
    }

    fn with_sources(mut self, sources: fsl_inspect::RenderSources) -> Self {
        self.render_sources = Some(sources);
        self
    }

    /// Retain the canonical wire output of an FSL outcome that the caller can
    /// only borrow, rendering text before the owner drops it.
    fn from_borrowed_document(
        document: &OutcomeDocument,
        sources: fsl_inspect::RenderSources,
        format: OutputFormat,
    ) -> Self {
        let bytes = match outcome_document_bytes(document) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Self::failure(
                    Category::InternalFailure,
                    format!("could not encode outcome document: {error}"),
                );
            }
        };
        let bytes = match String::from_utf8(bytes) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Self::failure(
                    Category::InternalFailure,
                    format!("could not encode outcome document as UTF-8: {error}"),
                );
            }
        };
        let mut result = Self {
            category: document.category(),
            document: None,
            document_bytes: Some(bytes),
            diagnostic: None,
            diagnostic_on_stderr: false,
            output: CommandOutput::Primary,
            text_output: None,
            analyze_document: None,
            render_sources: None,
            streamed: false,
            publication_deadline: None,
        };
        if format == OutputFormat::Text {
            let cancel = Cancel::new();
            let bounds = filament_exact::Bounds::new(
                fsl_foundation::setting::default_value_limits(),
                cancel,
            );
            let storage = filament_exact::StorageBudget::new(
                filament_exact::StorageClass::Workspace,
                u64::try_from(fsl_replay_base::limits::RenderLimits::default().output_bytes)
                    .unwrap_or(u64::MAX),
            );
            let rendered = fsl_inspect::render_outcome(
                document,
                fsl_inspect::RenderForm::Text,
                &sources,
                fsl_replay_base::limits::RenderLimits::default(),
                &bounds,
                &storage,
            );
            let Ok(rendered) = rendered else {
                return Self::failure(
                    Category::InternalFailure,
                    "could not render the outcome document as text",
                );
            };
            let mut rendered = rendered.into_value().as_str().to_owned();
            if let Some(hint) = observation_input_limit_hint(document) {
                if !rendered.is_empty() {
                    rendered.push('\n');
                }
                rendered.push_str(&hint);
            }
            if rendered.len() > fsl_replay_base::limits::RenderLimits::default().output_bytes {
                return Self::failure(
                    Category::InternalFailure,
                    "could not render the outcome document as text",
                );
            }
            result.text_output = Some(rendered);
        }
        result
    }

    fn with_diagnostic(mut self, message: impl Into<String>) -> Self {
        self.diagnostic = Some(message.into());
        self
    }
}

fn write_result_diagnostics<W: Write>(
    result: &CommandResult,
    format: OutputFormat,
    sink: &mut W,
) -> io::Result<()> {
    if let Some(message) = &result.diagnostic {
        if result.diagnostic_on_stderr
            || (format != OutputFormat::Json && result.text_output.is_none())
        {
            return write_diagnostic(sink, "DriverDiagnostic", message);
        }
    }
    // The selected primary output already carries FSL's diagnostics: as
    // structured members in JSON or as rendered lines in text mode.
    if format == OutputFormat::Json || result.text_output.is_some() {
        return Ok(());
    }
    if let Some(document) = &result.document {
        for diagnostic in document.diagnostics() {
            write_diagnostic(sink, "FslDiagnostic", diagnostic.message())?;
        }
    }
    Ok(())
}

/// Record a refused `--clocks` as FSL records an invalid request: no stage
/// reached, the catalog code and the cause naming the flag.
fn clocks_refusal(operation: Operation, refusal: crate::clocks::ClocksRefusal) -> CommandResult {
    let message = refusal.message;
    CommandResult::document(
        OutcomeDocument::new(operation, None, refusal.code.category()).with_diagnostics(vec![
            OutcomeDiagnostic::new(
                Some(refusal.cause),
                refusal.code.as_str(),
                None,
                message.clone(),
            ),
        ]),
    )
    .with_diagnostic(message)
}

/// A run result FSL writes as its native document rather than an FR-286
/// outcome: the document unchanged in machine mode and its text form
/// otherwise, under the category FSL's exit code names (FR-285).
#[implements("FR-002-AC-35", "FR-002-AC-42")]
fn native_result(document: serde_json::Value, exit_code: u8) -> CommandResult {
    let Some(category) = Category::ALL
        .into_iter()
        .find(|category| category.exit_code() == exit_code)
    else {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("FSL's run exit code {exit_code} names no category"),
        );
    };
    native_result_with_category(document, category)
}

/// Retain the category supplied by the native operation when constructing its
/// document and text output, without reversing the category's exit code.
#[implements("FR-002-AC-35", "FR-002-AC-42")]
fn native_result_with_category(document: serde_json::Value, category: Category) -> CommandResult {
    CommandResult {
        category,
        document: None,
        document_bytes: None,
        diagnostic: None,
        diagnostic_on_stderr: false,
        output: CommandOutput::Primary,
        text_output: Some(if document["format"] == WireFormat::MonitorRun.as_str() {
            let mut lines = vec![format!(
                "run: {} (exit {})",
                category.as_str(),
                category.exit_code()
            )];
            lines.extend(
                document["events"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(monitor_event_text),
            );
            lines.push(monitor_summary_text(&document["summary"]));
            let mut text = lines.join("\n");
            text.push('\n');
            text
        } else {
            native_text::run_text(&document, category).unwrap_or_else(|| {
                let mut text = document.to_string();
                text.push('\n');
                text
            })
        }),
        analyze_document: Some(document),
        render_sources: None,
        streamed: false,
        publication_deadline: None,
    }
}

/// Validate a lifecycle document's category/exit pair and select its JSON or
/// text projection without changing the FSL document.
#[implements("FSpec-FR-833-AC-20", "FR-865-AC-27")]
fn lifecycle_result(
    document: serde_json::Value,
    exit_code: u8,
    format: OutputFormat,
    operation: &str,
    sources: &fsl_command::Sources,
) -> CommandResult {
    lifecycle_result_with(
        document,
        exit_code,
        format,
        operation,
        |document, category| {
            analyze_text(document, category, &fsl_command::render_sources(sources))
        },
    )
}

/// [`lifecycle_result`] with the operation's own text projection.
#[implements("FSpec-FR-833-AC-20")]
fn lifecycle_result_with(
    document: serde_json::Value,
    exit_code: u8,
    format: OutputFormat,
    operation: &str,
    text: impl FnOnce(&serde_json::Value, Category) -> String,
) -> CommandResult {
    let label = document["category"].as_str().unwrap_or_default();
    let Some(category) = Category::ALL
        .into_iter()
        .find(|category| category.as_str() == label && category.exit_code() == exit_code)
    else {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("the {operation} document's category `{label}` does not give exit {exit_code}"),
        );
    };
    let text_output = (format == OutputFormat::Text).then(|| text(&document, category));
    CommandResult {
        category,
        document: None,
        document_bytes: None,
        diagnostic: None,
        diagnostic_on_stderr: false,
        output: CommandOutput::Primary,
        text_output,
        analyze_document: Some(document),
        render_sources: None,
        streamed: false,
        publication_deadline: None,
    }
}

/// FSL FR-621's text rendering: one line per item,
/// `<request_index> <claim_name> <record label>` and the record's cause or
/// proof basis when it has one, the composition lines of a natively settled
/// composition item, then the document category.
#[implements("FR-865-AC-26", "FR-865-AC-27")]
fn analyze_text(
    document: &serde_json::Value,
    category: Category,
    sources: &fsl_inspect::RenderSources,
) -> String {
    let mut text = String::new();
    let items = document["items"].as_array().map_or(&[][..], Vec::as_slice);
    for item in items {
        let index = item["request_index"].as_u64().map_or_else(
            || item["request_index"].to_string(),
            |index| index.to_string(),
        );
        let name = item["claim_name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("-");
        let record = &item["record"];
        // An `invalid-request` disposition record is labelled `invalid-request`
        // (FSL FR-621), whether it carries no `result` or the `declined`
        // result whose cause is `invalid-request`.
        let invalid_request = record.as_object().is_some_and(|fields| {
            !fields.contains_key("result") || record["cause"]["code"] == "invalid-request"
        });
        let label = if invalid_request {
            "invalid-request"
        } else {
            record["result"].as_str().unwrap_or("-")
        };
        text.push_str(&format!("{index} {name} {label}"));
        if let Some(detail) = analyze_detail(record) {
            text.push(' ');
            text.push_str(&detail);
        }
        for (name, value) in [
            ("capability", &record["diagnostic"]["detail"]["kind"]),
            ("backend", &record["backend"]),
            ("certification", &record["certification"]),
            ("extent", &item["request"]["extent"]),
        ] {
            if !value.is_null() {
                text.push_str(&format!(
                    " {name}={}",
                    value
                        .as_str()
                        .map_or_else(|| compact_json(value), str::to_owned)
                ));
            }
        }
        text.push('\n');
        for diagnostic in item["diagnostics"].as_array().into_iter().flatten() {
            if let Some(line) = unusable_counterexample_line(diagnostic) {
                text.push_str(&line);
                text.push('\n');
            }
        }
        if item["request"]["kind"] != "composition" {
            for line in sources
                .counterexample_lines(&item["counterexample"])
                .into_iter()
                .flatten()
            {
                text.push_str(&line);
                text.push('\n');
            }
        }
        for line in crate::composition_text::composition_lines(item, items) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    text.push_str(category.as_str());
    text.push('\n');
    text
}

/// The text rendering of a native-generate outcome: one line per item,
/// `<request_index> <target> <result>` with the artifact count when the item
/// generated any, the item's diagnostics, then the document category.
fn generate_text(document: &serde_json::Value, category: Category) -> String {
    let mut text = String::new();
    for item in document["items"].as_array().into_iter().flatten() {
        let index = item["request_index"].as_u64().map_or_else(
            || item["request_index"].to_string(),
            |index| index.to_string(),
        );
        let target = item["target"].as_str().unwrap_or("-");
        let result = item["result"].as_str().unwrap_or("-");
        text.push_str(&format!("{index} {target} {result}"));
        let artifacts = item["artifacts"].as_array().map_or(0, Vec::len);
        if artifacts > 0 {
            text.push_str(&format!(" artifacts={artifacts}"));
        }
        text.push('\n');
        for diagnostic in item["diagnostics"].as_array().into_iter().flatten() {
            let code = diagnostic["code"].as_str().unwrap_or("-");
            let label = match diagnostic["cause"].as_str() {
                Some(cause) => format!("{code}/{cause}"),
                None => code.to_owned(),
            };
            let message = diagnostic["message"].as_str().unwrap_or_default();
            text.push_str(&format!("  diagnostic: {label}: {message}\n"));
        }
    }
    text.push_str(category.as_str());
    text.push('\n');
    text
}

/// The FR-022 line of FSL's typed unusable-provider-counterexample item
/// diagnostic: its code, cause and FSL's reason spelling, with the driver's
/// fixed phrase for that reason and no provider-supplied text.
fn unusable_counterexample_line(diagnostic: &serde_json::Value) -> Option<String> {
    let code = diagnostic["code"]
        .as_str()
        .filter(|code| *code == "invalid_result")?;
    let cause = diagnostic["cause"]
        .as_str()
        .filter(|cause| *cause == "invalid-value")?;
    let reason = UnusableCounterexample::from_spelling(diagnostic["reason"].as_str()?)?;
    let phrase = match reason {
        UnusableCounterexample::AssignmentNotClaimParameter => {
            "assignment names a node that is not a claim parameter"
        }
        UnusableCounterexample::ClaimParameterUnassigned => "claim parameter has no assignment",
        UnusableCounterexample::NodeIdUnresolved => {
            "assignment node id does not resolve in the package"
        }
        UnusableCounterexample::PackageGraphUnreadable => "package graph is unreadable",
        UnusableCounterexample::ParameterValueKindMismatch => {
            "assignment value has the wrong kind for its claim parameter"
        }
    };
    Some(format!(
        "  diagnostic: {code}/{cause}: provider counterexample unusable [{}]: {phrase}",
        reason.as_str()
    ))
}

/// The record's disposition diagnostic, cause or proof basis, compactly.
fn analyze_detail(record: &serde_json::Value) -> Option<String> {
    if let Some(code) = record["diagnostic"]["code"].as_str() {
        return Some(match record["diagnostic"]["cause"].as_str() {
            Some(cause) => format!("{code}/{cause}"),
            None => code.to_owned(),
        });
    }
    if let Some(cause) = record.get("cause").filter(|cause| !cause.is_null()) {
        return Some(native_text::cause_text(cause));
    }
    let basis = record.get("basis").filter(|basis| !basis.is_null())?;
    Some(compact_json(basis))
}

fn compact_json(value: &serde_json::Value) -> String {
    ix_cli_kit::json::encode_canonical(value, false).unwrap_or_else(|_| value.to_string())
}

/// The operands of `fsl monitor` (FR-025): one `native-monitor/1` request file
/// and the record stream's source, `--input <file>` or standard input.
struct MonitorOptions {
    path: PathBuf,
    input: Option<PathBuf>,
    alerts: Option<PathBuf>,
    /// Each `--limit name=value` (FR-003).
    limits: LimitOverrides,
    /// `--provider-config` and `--provider-limit`, as every provider-routing
    /// verb takes them (FSL FR-287, FR-644).
    providers: ProviderArguments,
}

impl MonitorOptions {
    fn from_scanned(scanned: &Scanned) -> Result<Self, OptionRefusal> {
        let input = scanned.value(options::INPUT).map(PathBuf::from);
        let alerts = scanned.value(options::ALERTS).map(PathBuf::from);
        let mut providers = ProviderArguments::default();
        providers.take_all(scanned)?;
        let limit_operands = limit_operands(scanned)?;
        let limits = LimitOverrides::parse(&limit_operands).map_err(|error| {
            limit_usage_message(
                &error,
                "monitor",
                &command_setting_names(&base_command_limits(Verb::Monitor)),
            )
        })?;
        let [path] = scanned.positionals.as_slice() else {
            return Err(entry_usage(Verb::Monitor).into());
        };
        Ok(Self {
            path: PathBuf::from(path),
            input,
            alerts,
            limits,
            providers,
        })
    }
}

/// Writes each encoded line to stdout and, for settled alerts, to the alert
/// sink. Each sink keeps its own write status.
struct MonitorOutput {
    format: OutputFormat,
    closed: bool,
    failure: Option<io::Error>,
    alerts: Option<File>,
    alert_failure: Option<io::Error>,
}

impl MonitorOutput {
    #[implements("FR-025-AC-11", "FR-025-AC-12")]
    fn event(&mut self, event: &serde_json::Value) {
        let alert = event["settled"].as_bool() == Some(true)
            && matches!(event["category"].as_str(), Some("violation" | "incomplete"));
        self.line(event, alert, || monitor_event_text(event));
    }

    fn line(&mut self, value: &serde_json::Value, alert: bool, text: impl FnOnce() -> String) {
        let stdout = !self.closed && self.failure.is_none();
        let alert = if alert { self.alerts.as_mut() } else { None };
        if self.alert_failure.is_some() || (!stdout && alert.is_none()) {
            return;
        }
        let mut line = if self.format == OutputFormat::Json {
            match ix_cli_kit::json::encode_canonical(value, false) {
                Ok(encoded) => encoded,
                Err(error) => {
                    self.failure = Some(io::Error::other(error.to_string()));
                    return;
                }
            }
        } else {
            text()
        };
        line.push('\n');
        if stdout {
            match streams::write_primary_stdout(line.as_bytes()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => self.closed = true,
                Err(error) => self.failure = Some(error),
            }
        }
        if let Some(output) = alert {
            if let Err(error) = output
                .write_all(line.as_bytes())
                .and_then(|()| output.flush())
            {
                self.alert_failure = Some(error);
            }
        }
    }
}

fn monitor_status(settled: &serde_json::Value) -> &'static str {
    if settled == &serde_json::Value::Bool(true) {
        "settled"
    } else {
        "pending"
    }
}

#[implements("FR-025-AC-8", "FR-002-AC-42")]
fn monitor_event_text(event: &serde_json::Value) -> String {
    format!(
        "{} {} {} {}",
        event["record"],
        event["clause"].as_str().unwrap_or("-"),
        event["category"].as_str().unwrap_or("-"),
        monitor_status(&event["settled"]),
    )
}

#[implements("FR-025-AC-8", "FR-002-AC-42")]
fn monitor_summary_text(summary: &serde_json::Value) -> String {
    let mut lines: Vec<String> = summary["clauses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|clause| {
            format!(
                "{} {} {}",
                clause["clause"].as_str().unwrap_or("-"),
                clause["category"].as_str().unwrap_or("-"),
                monitor_status(&clause["settled"]),
            )
        })
        .collect();
    lines.push(format!(
        "records {} refused {}",
        summary["records"], summary["refused"]
    ));
    if let (Some(checked), Some(violations), Some(gaps)) = (
        summary["checked"].as_u64(),
        summary["violations"].as_u64(),
        summary["gaps"].as_u64(),
    ) {
        lines.push(format!(
            "checked {checked} violations {violations} gaps {gaps}"
        ));
    }
    lines.join("\n")
}

/// The monitor's record stream, read on its own thread so a cancelled run
/// ends the stream without waiting for a blocked read (FR-025).
struct CancellableRecords {
    read_next: std::sync::mpsc::Sender<()>,
    records: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    cancel: Cancel,
}

impl CancellableRecords {
    /// How often a waiting read looks at the cancellation handle.
    const POLL: std::time::Duration = std::time::Duration::from_millis(20);

    fn new(reader: Box<dyn io::BufRead + Send>, cancel: Cancel) -> Self {
        let (read_next, requests) = std::sync::mpsc::channel();
        let (sender, records) = std::sync::mpsc::sync_channel(1);
        // A request starts exactly one record read. The run can publish and
        // flush its events before requesting another record.
        let _ = std::thread::Builder::new()
            .name("fsl-monitor-records".to_owned())
            .spawn(move || {
                let mut lines = io::BufRead::split(reader, b'\n');
                while requests.recv().is_ok() {
                    let Some(record) = lines.next() else {
                        break;
                    };
                    if sender.send(record).is_err() {
                        break;
                    }
                }
            });
        Self {
            read_next,
            records,
            cancel,
        }
    }

    #[implements("FR-025-AC-9")]
    fn next_with(
        &self,
        mut receive: impl FnMut() -> Result<io::Result<Vec<u8>>, std::sync::mpsc::RecvTimeoutError>,
    ) -> Option<io::Result<Vec<u8>>> {
        loop {
            if self.cancel.cause().is_some() {
                return None;
            }
            match receive() {
                Ok(record) if self.cancel.cause().is_none() => return Some(record),
                Ok(_) => return None,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Iterator for CancellableRecords {
    type Item = io::Result<Vec<u8>>;

    #[implements("FR-025-AC-9")]
    fn next(&mut self) -> Option<Self::Item> {
        if self.cancel.cause().is_some() || self.read_next.send(()).is_err() {
            return None;
        }
        self.next_with(|| self.records.recv_timeout(Self::POLL))
    }
}

/// Run the `native-monitor/1` request over its record stream, writing each
/// event to standard output before the next record is read, then the summary.
/// The exit code is FSL's. A refusal before any record is read is the
/// command-error envelope.
#[implements("FR-025-AC-1", "FR-025-AC-2", "FR-025-AC-9")]
fn monitor(options: &MonitorOptions, format: OutputFormat) -> CommandResult {
    let caller = match apply_command_limits(&options.limits, base_command_limits(Verb::Monitor)) {
        Ok(limits) => limits,
        Err(message) => return CommandResult::input_refusal(Operation::Monitor, message),
    };
    let alerts = match &options.alerts {
        Some(path) => match OpenOptions::new().create(true).append(true).open(path) {
            Ok(file) => Some(file),
            Err(error) => {
                return CommandResult::input_refusal(
                    Operation::Monitor,
                    format!("could not open --alerts `{}`: {error}", path.display()),
                );
            }
        },
        None => None,
    };
    let reader: Box<dyn io::BufRead + Send> = match &options.input {
        Some(path) => match File::open(path) {
            Ok(file) => Box::new(io::BufReader::new(file)),
            Err(error) => {
                return CommandResult::input_refusal(
                    Operation::Monitor,
                    format!("could not open --input `{}`: {error}", path.display()),
                );
            }
        },
        None => Box::new(io::BufReader::new(io::stdin())),
    };
    let config = match load_provider_config(&options.providers) {
        Ok(config) => config,
        Err(refusal) => return *refusal,
    };
    let path = options.path.clone();
    // The run is one signal-reporting session: SIGINT or SIGTERM cancels the
    // handle with cause `requested`, the record stream ends at once even
    // while a read blocks, and FSL retains the cancelled prefix's summary and exit.
    // The configured providers start inside it and FSL routes the request's
    // `items` to them before the first record (FSL FR-644, FR-635).
    let ran = with_started_providers(
        config,
        &options.providers,
        true,
        move |negotiation, engines, provider_options, cancel, _signals| {
            let mut output = MonitorOutput {
                format,
                closed: false,
                failure: None,
                alerts,
                alert_failure: None,
            };
            let records = CancellableRecords::new(reader, cancel.clone());
            let summary = command::monitor(
                &path,
                records,
                &mut |event| {
                    output.event(event.as_value());
                    if output.alert_failure.is_some() {
                        cancel.cancel(filament_exact::CancelCause::Requested);
                    }
                },
                command::MonitorProviders {
                    negotiate: negotiation,
                    providers: engines,
                    options: provider_options,
                },
                RunLimits::default(),
                &caller,
                cancel,
            );
            (summary, output)
        },
    );
    let (summary, mut output) = match ran {
        Ok(Ok(ran)) => ran,
        Ok(Err(failure)) => return failure.into_result(Operation::Monitor),
        Err(error) => {
            return CommandResult::failure(
                Category::InternalFailure,
                format!("could not initialize process signal handling: {error}"),
            );
        }
    };
    if let Some(error) = output.alert_failure {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("could not write --alerts: {error}"),
        );
    }
    let summary = match summary {
        Ok(summary) => summary,
        Err(error) => {
            return CommandResult::document(error.outcome_document());
        }
    };
    output.line(summary.as_value(), false, || {
        monitor_summary_text(summary.as_value())
    });
    if let Some(error) = output.failure {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("could not write the monitor stream: {error}"),
        );
    }
    let Some(category) = Category::ALL
        .into_iter()
        .find(|category| category.exit_code() == summary.exit_code)
    else {
        return CommandResult::failure(
            Category::InternalFailure,
            format!(
                "the monitor exit code {} names no category",
                summary.exit_code
            ),
        );
    };
    CommandResult {
        category,
        document: None,
        document_bytes: None,
        diagnostic: None,
        diagnostic_on_stderr: false,
        output: CommandOutput::Primary,
        text_output: None,
        analyze_document: None,
        render_sources: None,
        streamed: true,
        publication_deadline: None,
    }
}

/// Dispatch the root verb while preserving its FSL-owned result category.
///
/// FR-002 decides a verb's invocation in order: the root `--format` checks
/// ran in [`parse_invocation`]; then an option the verb's table entry does
/// not list refuses, a help option answers, the verb's operand and value
/// checks refuse, and only then does the operation run.
#[implements("FR-002-AC-28", "FR-002-AC-34")]
fn dispatch(verb: Verb, format: OutputFormat, raw_arguments: &[OsString]) -> CommandResult {
    let Some(entry) = options::entry(verb.name()) else {
        return unrouted_option_refusal(verb, raw_arguments)
            .or_else(|| unrouted_help_request(verb, raw_arguments))
            .unwrap_or_else(|| unrouted_verb(verb, format));
    };
    let scanned = match options::scan(entry, raw_arguments) {
        Ok(Scan::Help) => return CommandResult::plain(entry.help()),
        Ok(Scan::Options(scanned)) => scanned,
        Err(options::Refusal::Usage(message)) => return refusal_for(verb, message),
        Err(options::Refusal::Repeated(message)) => {
            return if verb == Verb::Version {
                version_refusal(message)
            } else {
                CommandResult::failure(Code::InvalidRequest.category(), message)
            };
        }
    };
    let Some(operation) = verb.operation() else {
        return inventory(&scanned, format);
    };
    if scanned.has(options::EXAMPLE) || scanned.has(options::EXAMPLE_EVIDENCE) {
        return request_example(verb, operation, &scanned);
    }
    match verb {
        Verb::Analyze | Verb::Prove | Verb::Replay => {
            match RequestOptions::from_scanned(verb, &scanned) {
                Ok(options) if verb == Verb::Analyze => analyze(&options, format),
                Ok(options) if verb == Verb::Prove => prove(&options, format),
                Ok(options) => replay(&options, format),
                Err(error) => option_refusal(operation, &error),
            }
        }
        Verb::Generate => match GenerateOptions::from_scanned(&scanned) {
            Ok(options) => generate(&options, format),
            Err(error) => option_refusal(operation, &error),
        },
        Verb::Monitor => match MonitorOptions::from_scanned(&scanned) {
            Ok(options) => monitor(&options, format),
            Err(error) => option_refusal(operation, &error),
        },
        Verb::Run => match RunOptions::from_scanned(&scanned) {
            Ok(options) => with_format_as(run(options), format, Some("run")),
            Err(error) => option_refusal(operation, &error),
        },
        Verb::Export => match ExportOptions::from_scanned(&scanned) {
            Ok(options) => export(&options, format),
            Err(error) => CommandResult::input_refusal(operation, error),
        },
        Verb::Compile => match CompileOptions::from_scanned(&scanned) {
            Ok(options) => with_format_as(compile(options, format), format, Some("compile")),
            Err(error) => CommandResult::input_refusal(operation, error),
        },
        Verb::Check if options::FENCE_OPTIONS.iter().any(|name| scanned.has(name)) => {
            with_format(check_fence_inventory(&scanned), format)
        }
        Verb::Check => match CheckOptions::from_scanned(&scanned) {
            Ok(options) => with_format(check_source(options, format), format),
            Err(error) => option_refusal(operation, &error),
        },
        Verb::Parse => match SourceOptions::from_scanned(verb, &scanned) {
            Ok(options) => with_format(parse_source(options), format),
            Err(error) => CommandResult::input_refusal(operation, error),
        },
        Verb::Format => match SourceOptions::from_scanned(verb, &scanned) {
            Ok(options) => source_preflight(
                &options,
                operation,
                fsl_cst::SyntaxLimits::default().source_bytes,
            )
            .unwrap_or_else(|| format_source(options)),
            Err(error) => CommandResult::input_refusal(operation, error),
        },
        Verb::Inspect => match InspectOptions::from_scanned(&scanned) {
            Ok(options) => inspect(&options, format),
            Err(error) => CommandResult::input_refusal(operation, error),
        },
        Verb::Version => inventory(&scanned, format),
    }
}

/// A refusal of `version`: one diagnostic line on stderr, empty stdout and
/// exit 20 (FSpec FR-560-AC-3, FR-002-AC-39). `version` writes no outcome
/// document, so the refusal keeps the configuration-preflight channel rule.
#[implements("FR-002-AC-39")]
fn version_refusal(message: impl Into<String>) -> CommandResult {
    let mut result = CommandResult::failure(Category::Refusal, message);
    result.output = CommandOutput::ConfigurationPreflight;
    result
}

/// An internal failure of `version`: the same channel as its refusals, with the
/// internal-failure exit code, so the diagnostic reaches stderr.
fn version_failure(message: impl Into<String>) -> CommandResult {
    let mut result = CommandResult::failure(Category::InternalFailure, message);
    result.output = CommandOutput::ConfigurationPreflight;
    result
}

/// The refusal of `verb` for `message`: an outcome document for a verb that
/// has an operation, the `version` channel for the one that has none.
#[implements("FR-002-AC-39")]
fn refusal_for(verb: Verb, message: impl Into<String>) -> CommandResult {
    match verb.operation() {
        Some(operation) => CommandResult::input_refusal(operation, message),
        None => version_refusal(message),
    }
}

/// `fsl version [--format text|json] [--kind <list>]` (FSpec FR-560): FSL's
/// `version` operation over the registry of every provider this binary links,
/// written unchanged. The listing is a set of descriptors, not an
/// availability claim.
#[implements("FR-002-AC-38", "FR-002-AC-39", "FR-002-AC-41")]
fn inventory(scanned: &Scanned, format: OutputFormat) -> CommandResult {
    if let Some(extra) = scanned.positionals.first() {
        return version_refusal(format!(
            "version takes no operand; unexpected `{}`",
            extra.to_string_lossy()
        ));
    }
    let kind = match scanned.value(options::KIND).map(|value| value.to_str()) {
        Some(None) => return version_refusal(format!("{} requires a list name", options::KIND)),
        Some(Some(kind)) => Some(kind),
        None => None,
    };
    let wire_format = match format {
        OutputFormat::Text => "text",
        OutputFormat::Json => "json",
    };
    let request = match command::VersionRequest::from_wire(Some(wire_format), kind) {
        Ok(request) => request,
        Err(refusal) => return version_refusal(refusal.to_string()),
    };
    let linked = match filament_driver::linked_set() {
        Ok(linked) => linked,
        Err(error) => {
            return version_failure(format!(
                "could not build the linked provider set: {error:?}"
            ));
        }
    };
    let registry = match linked.registry() {
        Ok(registry) => registry,
        Err(error) => {
            return version_failure(format!("could not build the linked registry: {error:?}"));
        }
    };
    match command::version(&request, &registry) {
        Ok(output) => match String::from_utf8(output.bytes) {
            Ok(text) => CommandResult::plain(text),
            Err(error) => version_failure(format!("the build inventory is not UTF-8: {error}")),
        },
        Err(refusal) => version_refusal(refusal.to_string()),
    }
}

/// `fsl <verb> --example` and `fsl export --example-evidence` (FR-028): the
/// minimal valid request FSL's `request_example` returns for the verb,
/// followed by one newline, in every output format. Any operand or option
/// other than `--format` refuses before a file is read.
fn request_example(verb: Verb, operation: Operation, scanned: &Scanned) -> CommandResult {
    let selected = [options::EXAMPLE, options::EXAMPLE_EVIDENCE]
        .into_iter()
        .filter(|name| scanned.has(name))
        .collect::<Vec<_>>();
    let primary = selected[0];
    let other = scanned
        .positionals
        .first()
        .map(|operand| format!("`{}`", operand.to_string_lossy()))
        .or_else(|| selected.get(1).map(|name| (*name).to_owned()))
        .or_else(|| {
            scanned
                .options
                .iter()
                .map(|(name, _)| *name)
                .find(|name| !selected.contains(name) && *name != options::FORMAT)
                .map(str::to_owned)
        });
    if let Some(other) = other {
        return CommandResult::input_refusal(
            operation,
            format!("{primary} cannot be combined with {other}"),
        );
    }
    let (format, selection) = match (verb, primary) {
        (Verb::Export, options::EXAMPLE_EVIDENCE) => {
            (WireFormat::RunRequest, Some(ExportSelection::Evidence))
        }
        (Verb::Export, _) => (WireFormat::RunRequest, Some(ExportSelection::Ordinary)),
        (Verb::Compile, _) => (WireFormat::CompileRequest, None),
        (Verb::Analyze, _) => (WireFormat::AnalyzeRequest, None),
        (Verb::Monitor, _) => (WireFormat::MonitorRequest, None),
        (Verb::Replay, _) => (WireFormat::ReplayRequest, None),
        (Verb::Generate, _) => (WireFormat::GenerateRequest, None),
        _ => (WireFormat::RunRequest, None),
    };
    match command::request_example(format.as_str(), selection) {
        Ok(mut example) => {
            example.push('\n');
            CommandResult::plain(example)
        }
        Err(error) => CommandResult::input_refusal(operation, error.to_string()),
    }
}

/// An unknown option on an unrouted verb refuses as it does on a routed one.
/// Help and version spellings are left for the unsupported answer (FR-002-AC-25).
fn unrouted_option_refusal(verb: Verb, raw_arguments: &[OsString]) -> Option<CommandResult> {
    let entry = options::unrouted_entry(verb.name())?;
    let arguments: Vec<OsString> = raw_arguments
        .iter()
        .filter(|argument| {
            argument.to_str().is_none_or(|text| {
                !options::HELP_OPTIONS.contains(&text) && !options::VERSION_OPTIONS.contains(&text)
            })
        })
        .cloned()
        .collect();
    match options::scan(entry, &arguments) {
        Err(options::Refusal::Usage(message)) => Some(refusal_for(verb, message)),
        Ok(_) | Err(options::Refusal::Repeated(_)) => None,
    }
}

/// `fsl <verb> --help` for a verb this build does not route: its usage, led by
/// the line saying it is not available, exit 0 (FR-002-AC-25).
fn unrouted_help_request(verb: Verb, raw_arguments: &[OsString]) -> Option<CommandResult> {
    let entry = options::unrouted_entry(verb.name())?;
    raw_arguments
        .iter()
        .any(|argument| {
            argument
                .to_str()
                .is_some_and(|text| options::HELP_OPTIONS.contains(&text))
        })
        .then(|| CommandResult::plain(entry.unrouted_help()))
}

/// The library operation an accepted but unrouted verb names, `None` for a
/// routed verb.
#[implements("FR-002-AC-28")]
fn unrouted_operation(verb: Verb) -> Option<Operation> {
    match verb {
        Verb::Parse
        | Verb::Format
        | Verb::Check
        | Verb::Compile
        | Verb::Run
        | Verb::Export
        | Verb::Analyze
        | Verb::Prove
        | Verb::Generate
        | Verb::Inspect
        | Verb::Version
        | Verb::Monitor
        | Verb::Replay => None,
    }
}

/// In text mode, replace the result's outcome document with FSL's FR-865 text
/// form of it, built from the same document and the sources the command read.
/// Machine mode keeps the document untouched and the exit category never moves.
fn with_format(result: CommandResult, format: OutputFormat) -> CommandResult {
    with_format_as(result, format, None)
}

/// `rendered` with its leading `<operation>: ` header replaced by `<command>: `;
/// text that does not begin with that header is returned unchanged.
fn relabel_header(rendered: &str, operation: &str, command: &str) -> String {
    match rendered
        .strip_prefix(operation)
        .and_then(|rest| rest.strip_prefix(": "))
    {
        Some(rest) => format!("{command}: {rest}"),
        None => rendered.to_owned(),
    }
}

/// `result` with its text output's `<operation>: ` header relabelled to `<command>: `.
#[implements("FR-002-AC-13")]
fn with_text_header(mut result: CommandResult, operation: &str, command: &str) -> CommandResult {
    if let Some(text) = result.text_output.as_deref() {
        result.text_output = Some(relabel_header(text, operation, command));
    }
    result
}

/// Render a result using the invoked CLI verb as its text header when one is
/// supplied, while preserving the machine outcome document unchanged.
fn with_format_as(
    mut result: CommandResult,
    format: OutputFormat,
    command_name: Option<&'static str>,
) -> CommandResult {
    if format != OutputFormat::Text {
        return result;
    }
    let Some(document) = result.document.as_ref() else {
        return result;
    };
    let sources = result
        .render_sources
        .take()
        .unwrap_or_else(|| fsl_inspect::RenderSources::from_sources([]));
    let cancel = Cancel::new();
    let bounds =
        filament_exact::Bounds::new(fsl_foundation::setting::default_value_limits(), cancel);
    let storage = filament_exact::StorageBudget::new(
        filament_exact::StorageClass::Workspace,
        u64::try_from(fsl_replay_base::limits::RenderLimits::default().output_bytes)
            .unwrap_or(u64::MAX),
    );
    match fsl_inspect::render_outcome(
        document,
        fsl_inspect::RenderForm::Text,
        &sources,
        fsl_replay_base::limits::RenderLimits::default(),
        &bounds,
        &storage,
    ) {
        Ok(staged) => {
            let mut rendered = staged.into_value().as_str().to_owned();
            if let Some(command_name) = command_name {
                // Only the header the renderer wrote is replaced; text without it
                // (the first diagnostic line, for one) is left untouched.
                let operation = outcome_value(document)
                    .and_then(|value| value["operation"].as_str().map(str::to_owned));
                if let Some(operation) = operation {
                    rendered = relabel_header(&rendered, &operation, command_name);
                }
            }
            if let Some(hint) = observation_input_limit_hint(document) {
                if !rendered.is_empty() {
                    rendered.push('\n');
                }
                rendered.push_str(&hint);
            }
            if rendered.len() > fsl_replay_base::limits::RenderLimits::default().output_bytes {
                return CommandResult::failure(
                    Category::InternalFailure,
                    "could not render the outcome document as text",
                );
            }
            result.text_output = Some(rendered);
            result
        }
        Err(_) => CommandResult::failure(
            Category::InternalFailure,
            "could not render the outcome document as text",
        ),
    }
}

/// Add the driver's accepted CLI spelling when a request-provided observation
/// input limit stops a clause run. The structured FSL result remains unchanged.
fn observation_input_limit_hint(document: &OutcomeDocument) -> Option<String> {
    let value = outcome_value(document)?;
    let items = value.get("items")?.as_array()?;
    let cause = items.iter().find_map(|item| {
        let cause = item.get("cause")?;
        (cause.get("code")?.as_str()? == "stage_limit_exceeded"
            && cause.get("kind")?.as_str()? == "input-bytes-exceeded"
            && cause.get("setting")?.as_str()? == "observation.input_bytes")
            .then(|| cause.get("bound")?.as_str())
            .flatten()
    })?;
    Some(format!(
        "Hint: retry with --limit observation.input_bytes={cause}"
    ))
}

/// Refuse a verb this build accepts but does not route (FSpec FR-522): an
/// `unsupported_operation` document with cause `operation-not-routed` whose
/// detail names the verb under machine output; its text rendering goes to
/// stdout like every refusal (FR-002).
#[implements("FSpec-FR-522-AC-1")]
fn unrouted_verb(verb: Verb, format: OutputFormat) -> CommandResult {
    let Some(operation) = unrouted_operation(verb) else {
        return CommandResult::failure(
            Category::InternalFailure,
            format!("verb `{}` reached the unrouted-verb refusal", verb.name()),
        );
    };
    let name = verb.name();
    let document = filament_driver::outcome::unrouted_outcome(operation, name);
    let wire = (format == OutputFormat::Json)
        .then(|| unrouted_wire(&document, name))
        .flatten();
    let mut result = CommandResult::document(document);
    result.analyze_document = wire;
    result
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod generate_registry_tests {
    use super::{generate_text, Category};

    /// `--format text` names each generate item's index, target and result,
    /// the artifact count and the item's diagnostics, not analyze's
    /// `<index> - -`. No acceptance criterion is asserted here.
    #[test]
    fn generate_text_names_the_item_fields() {
        let document = serde_json::json!({"items": [
            {"request_index": 0, "target": "proof-harness", "result": "generated",
             "required": true, "artifacts": [{"bytes": "", "source_map": []}]},
            {"request_index": 1, "target": "aot-crate", "result": "unsupported",
             "required": true, "artifacts": [], "diagnostics": [{
                "code": "unsupported_projection", "cause": "unsupported-requested-capability",
                "message": "no generator arm"}]}
        ]});
        assert_eq!(
            generate_text(&document, Category::Unsupported),
            "0 proof-harness generated artifacts=1\n\
             1 aot-crate unsupported\n\
             \x20 diagnostic: unsupported_projection/unsupported-requested-capability: no generator arm\n\
             unsupported\n"
        );
    }

    /// The built-in Kani tool record names the driver crate and its version,
    /// not this binary's. No acceptance criterion is asserted here.
    #[test]
    fn linked_kani_registry_wire_carries_the_driver_tool_record() {
        let manifest = filament_driver::linked_set()
            .expect("the linked set builds")
            .into_generation()
            .manifest_snapshot()
            .into_iter()
            .find(|manifest| manifest.identity == "kani")
            .expect("kani is linked");
        let wire: serde_json::Value = serde_json::from_slice(
            manifest
                .wire
                .as_deref()
                .expect("the linked Kani manifest retains its tool record"),
        )
        .expect("the retained manifest is JSON");

        assert_eq!(
            wire["tool"],
            serde_json::json!({
                "name": "filament-driver",
                "version": filament_driver::DRIVER_VERSION
            })
        );
    }
}

/// The wire form of `document` with the verb as the first diagnostic's
/// `detail` payload.
fn unrouted_wire(document: &OutcomeDocument, verb: &str) -> Option<serde_json::Value> {
    let mut wire = outcome_value(document)?;
    let diagnostic = wire.get_mut("diagnostics")?.get_mut(0)?.as_object_mut()?;
    diagnostic.insert("detail".to_owned(), serde_json::json!({ "verb": verb }));
    Some(wire)
}

fn outcome_value(document: &OutcomeDocument) -> Option<serde_json::Value> {
    let bytes = outcome_document_bytes(document).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Route a result to stdout in the selected output mode (FR-002): a refusal
/// is written as its `filament-outcome/1` document in JSON mode and as the
/// text rendering of that document in text mode. A configuration preflight
/// retains its stderr diagnostic and empty stdout under FR-561. A result
/// that carries only a message becomes such a document, and a document the
/// command left unrendered is rendered in text mode.
#[implements("FSpec-FR-561-AC-2")]
fn finalize(mut result: CommandResult, verb: Verb, format: OutputFormat) -> CommandResult {
    if result.output == CommandOutput::ConfigurationPreflight {
        return result;
    }
    result.diagnostic_on_stderr = false;
    let messageless = result.document.is_none()
        && result.document_bytes.is_none()
        && result.analyze_document.is_none()
        && result.text_output.is_none();
    if messageless && !result.streamed && result.category != Category::Success {
        let message = result.diagnostic.clone().unwrap_or_else(|| {
            format!(
                "the command ended with category `{}` and produced no outcome",
                result.category.as_str()
            )
        });
        if let Some(operation) = verb.operation() {
            let document = message_document(operation, result.category, message);
            result.category = document.category();
            result.document = Some(document);
        }
    }
    if format == OutputFormat::Text
        && result.text_output.is_none()
        && result.analyze_document.is_none()
        && (result.document.is_some() || result.document_bytes.is_some())
    {
        let name = matches!(verb, Verb::Run | Verb::Compile).then(|| verb.name());
        return with_format_as(result, format, name);
    }
    result
}

/// The refusal document of a driver message: FSL's catalog code and cause the
/// message names (`<code>[/<cause>]: ...`), or the category's own code.
fn message_document(operation: Operation, category: Category, message: String) -> OutcomeDocument {
    let (category, code, cause) = match category {
        Category::Unsupported => (
            Category::Unsupported,
            "unsupported_operation",
            message
                .split_once(": ")
                .map(|(cause, _)| cause)
                .filter(|cause| !cause.contains(' '))
                .map(str::to_owned),
        ),
        Category::Refusal => match message.split_once(": ").map(|(head, _)| head) {
            Some("unknown_wire/unsupported-wire") => (
                Category::Refusal,
                "unknown_wire",
                Some("unsupported-wire".to_owned()),
            ),
            _ => (Category::Refusal, Code::InvalidRequest.as_str(), None),
        },
        // A message-only result of any other category has no code of its own
        // in the catalog; it is a driver fault, and says so in its category.
        Category::InternalFailure
        | Category::Success
        | Category::Violation
        | Category::Undefined
        | Category::Incomplete
        | Category::Pending
        | Category::Indeterminate
        | Category::Inconclusive => (
            Category::InternalFailure,
            Code::RuntimeInvariant.as_str(),
            None,
        ),
    };
    OutcomeDocument::new(operation, None, category).with_diagnostics(vec![OutcomeDiagnostic::new(
        cause.as_deref(),
        code,
        None,
        message,
    )])
}

/// Emit one result document with the kit's canonical JSON and stream APIs.
#[implements("FSpec-FR-561-AC-2")]
fn emit_result(result: &CommandResult, format: OutputFormat) -> Category {
    emit_result_with(result, format, streams::write_primary_stdout)
}

#[implements("FR-026-AC-7")]
fn emit_result_with(
    result: &CommandResult,
    format: OutputFormat,
    write_primary: impl FnMut(&[u8]) -> io::Result<()>,
) -> Category {
    emit_result_with_hook(result, format, write_primary, || {})
}

fn emit_result_with_hook(
    result: &CommandResult,
    format: OutputFormat,
    mut write_primary: impl FnMut(&[u8]) -> io::Result<()>,
    mut before_publication_poll: impl FnMut(),
) -> Category {
    if result.output == CommandOutput::ConfigurationPreflight {
        let mut stderr = io::stderr().lock();
        let _ = write_result_diagnostics(result, format, &mut stderr);
        return result.category;
    }
    let plain = result.document.is_none()
        && result.document_bytes.is_none()
        && result.analyze_document.is_none();
    let primary = if plain {
        result
            .text_output
            .as_ref()
            .map(|text| text.as_bytes().to_vec())
    } else if format == OutputFormat::Json {
        let encoded: Result<Option<Vec<u8>>, String> = if let Some(bytes) = &result.document_bytes {
            Ok(Some(bytes.as_bytes().to_vec()))
        } else {
            match &result.analyze_document {
                Some(document) => ix_cli_kit::json::encode_canonical(document, false)
                    .map(|encoded| Some(encoded.into_bytes()))
                    .map_err(|error| error.to_string()),
                None => result
                    .document
                    .as_ref()
                    .map(|document| {
                        outcome_document_bytes(document).map_err(|error| error.to_string())
                    })
                    .transpose(),
            }
        };
        match encoded {
            Ok(encoded) => encoded.map(|mut encoded| {
                encoded.push(b'\n');
                encoded
            }),
            Err(error) => {
                emit_diagnostic(
                    "OutputFailure",
                    &format!("could not encode outcome document: {error}"),
                );
                return Category::InternalFailure;
            }
        }
    } else {
        result
            .text_output
            .as_ref()
            .map(|text| text.as_bytes().to_vec())
    };
    let mut category = result.category;
    before_publication_poll();
    if let Some(expired) = publication_expiration(result, format) {
        return emit_result_with(&expired, format, write_primary);
    }
    if let Some(primary) = primary {
        match write_primary(&primary) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return result.category,
            Err(error) => {
                emit_diagnostic(
                    "OutputFailure",
                    &format!(
                        "OutputFailure: could not write {}: {error}",
                        if format == OutputFormat::Json {
                            "outcome document"
                        } else {
                            "formatted source"
                        }
                    ),
                );
                category = Category::InternalFailure;
            }
        }
    }
    category
}

/// FSL's document for a refused replay. FSL's replay projection writes a
/// cancel stop with cause `cancelled`, so the retained source (`requested` or
/// `deadline`) is restored with FSL's own cancel diagnostic.
#[implements("FR-026-AC-7")]
fn replay_refusal_document(
    refusal: &fsl_replay::ReplayRefusal,
    path: Option<&str>,
) -> OutcomeDocument {
    let document = OutcomeDocument::from_replay_refusal_at(refusal, path);
    match refusal {
        fsl_replay::ReplayRefusal::ValueMaterialization(filament_exact::Stop::Cancelled {
            cause,
        }) => document.with_diagnostics(vec![cancelled_diagnostic(*cause)]),
        _ => document,
    }
}

#[implements("FR-026-AC-7")]
fn publication_expiration(result: &CommandResult, format: OutputFormat) -> Option<CommandResult> {
    let deadline = result.publication_deadline.as_ref()?;
    let cause = deadline.guard.poll()?;
    let refusal =
        fsl_replay::ReplayRefusal::ValueMaterialization(filament_exact::Stop::Cancelled { cause });
    Some(with_format(
        CommandResult::document(replay_refusal_document(&refusal, deadline.path.to_str())),
        format,
    ))
}

pub(super) fn entrypoint() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match resolve_invocation(&arguments) {
        Ok(Invocation::Help) => help_exit_code(),
        Ok(Invocation::Version) => version_exit_code(),
        Ok(Invocation::Operation {
            verb,
            format,
            raw_arguments,
        }) => {
            // Check the exit invariant before output so a rejected reserved
            // result cannot accompany an outcome document.
            let result = dispatch(verb, format, &raw_arguments);
            let exit_result = category_exit_result(result.category);
            if exit_result == RESERVED_COMMAND_NOT_FOUND {
                if format == OutputFormat::Text {
                    let mut stderr = io::stderr().lock();
                    let _ = write_result_diagnostics(&result, format, &mut stderr);
                }
                process_exit_code(result.category)
            } else {
                process_exit_code(emit_result(&finalize(result, verb, format), format))
            }
        }
        Ok(Invocation::Refused { verb, error }) => {
            let result = match verb.operation() {
                Some(operation) => CommandResult {
                    diagnostic_on_stderr: true,
                    ..CommandResult::catalog_failure_for(operation, error.code(), error.to_string())
                },
                None => version_refusal(error.to_string()),
            };
            let result = finalize(result, verb, OutputFormat::Text);
            process_exit_code(emit_result(&result, OutputFormat::Text))
        }
        Err(error) => {
            // No verb is recognized, so no outcome operation exists to carry the
            // refusal: it stays the driver's own stderr line.
            emit_diagnostic("DriverDiagnostic", &error.to_string());
            process_exit_code(Category::Refusal)
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
mod outcome_tests {
    use ix_trace_rs::trace;
    use std::io;
    use std::process::ExitCode;

    use filament_semantic_value::catalog::Category;
    use fsl_replay::OutcomeDocument;
    use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
    use fsl_replay_base::outcome::label::Operation;

    use super::{
        process_exit_code, write_diagnostic, write_result_diagnostics, CliProviderError,
        CommandResult, ProviderStartFailure,
    };

    /// Startup failures remain typed until the caller renders the refusal.
    #[trace("FR-006-AC-27")]
    #[test]
    fn provider_start_failure_retains_the_original_host_error() {
        let error: CliProviderError = crate::process_provider::AdapterError::Start(
            filament_plugin_host::PluginError::Spawn {
                path: std::path::PathBuf::from("/missing/provider"),
                source: io::Error::new(io::ErrorKind::NotFound, "opaque launch failure"),
            },
        );
        let ProviderStartFailure::Host { name, error } =
            ProviderStartFailure::from_adapter("/missing/provider", error)
        else {
            panic!("the original typed host error must not be replaced by registration text");
        };
        assert_eq!(name, "/missing/provider");
        let crate::process_provider::AdapterError::Start(host) = error.as_ref() else {
            panic!("the original startup stage is retained");
        };
        let filament_plugin_host::PluginError::Spawn { path, source } = host.primary_cause() else {
            panic!("the native spawn failure is retained");
        };
        assert_eq!(path.as_path(), std::path::Path::new("/missing/provider"));
        assert_eq!(source.kind(), io::ErrorKind::NotFound);
        assert_eq!(source.to_string(), "opaque launch failure");
    }

    /// An unsupported host limit is not an invalid request.
    #[trace("FR-013-AC-18")]
    #[test]
    fn provider_platform_refusal_preserves_unsupported_without_a_fsl_document() {
        for operation in [
            Operation::Execute,
            Operation::Analyze,
            Operation::Replay,
            Operation::Monitor,
        ] {
            let error: CliProviderError = crate::process_provider::AdapterError::Start(
                filament_plugin_host::PluginError::UnsupportedPlatform {
                    limit: "max_memory_bytes",
                    platform: "macos",
                },
            );
            let result =
                ProviderStartFailure::from_adapter("/provider", error).into_result(operation);
            assert_eq!(result.category, Category::Unsupported);
            assert!(result.document.is_none());
            assert!(result.analyze_document.is_none());
            let mut stderr = Vec::new();
            write_result_diagnostics(&result, super::OutputFormat::Json, &mut stderr)
                .expect("diagnostic write");
            let stderr = String::from_utf8(stderr).expect("UTF-8 diagnostic");
            assert!(stderr.contains("unsupported-on-platform"), "{stderr}");
            assert!(
                stderr.contains("max_memory_bytes") && stderr.contains("macos"),
                "{stderr}"
            );
        }
    }

    /// Trace: FR-002-AC-2, FR-002-AC-4; one FSL exit result reaches process exit unchanged through the kit.
    #[test]
    fn process_code_is_fsl_category_exit_code_without_remapping() {
        let expected = [0, 10, 10, 20, 21, 22, 0, 11, 22, 30];
        assert_eq!(Category::ALL.len(), expected.len());
        for (category, expected_code) in Category::ALL.into_iter().zip(expected) {
            assert_eq!(process_exit_code(category), ExitCode::from(expected_code));
        }
    }

    struct ClosedPipe;

    impl io::Write for ClosedPipe {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    /// Trace: FR-002-AC-8; a closed diagnostic sink returns an error without panicking.
    #[test]
    fn diagnostic_write_reports_a_closed_stderr_pipe_without_panicking() {
        let mut sink = ClosedPipe;
        let error = write_diagnostic(&mut sink, "DriverDiagnostic", "refused request")
            .expect_err("closed pipe is reported to its caller");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    /// Trace: FR-002-AC-8; FSL document diagnostics are retained on stderr.
    #[test]
    fn typed_outcome_diagnostics_are_written_to_stderr() {
        let document = OutcomeDocument::new(Operation::Execute, None, Category::Refusal)
            .with_diagnostics(vec![OutcomeDiagnostic::new(
                None,
                "invalid-request",
                None,
                "the selected function has no parameter named x",
            )]);
        let result = CommandResult::document(document);
        let mut stderr = Vec::new();
        write_result_diagnostics(&result, super::OutputFormat::Text, &mut stderr)
            .expect("write FSL diagnostic");
        assert_eq!(stderr, b"the selected function has no parameter named x\n");
    }

    /// FR-002: a result with neither a document nor a message, and a
    /// message-only result of a category the catalog gives no code, still
    /// write an outcome: an internal failure that says so.
    #[trace("FR-002-AC-18")]
    #[test]
    fn finalize_never_leaves_a_failed_result_without_an_outcome() {
        use super::{finalize, OutputFormat, Verb};
        for format in [OutputFormat::Text, OutputFormat::Json] {
            for category in [
                Category::Violation,
                Category::Undefined,
                Category::Refusal,
                Category::Unsupported,
                Category::Incomplete,
                Category::Pending,
                Category::Indeterminate,
                Category::Inconclusive,
                Category::InternalFailure,
            ] {
                let mut bare = CommandResult::plain(String::new());
                bare.text_output = None;
                bare.category = category;
                let result = finalize(bare, Verb::Check, format);
                let document = result.document.as_ref().expect("an outcome document");
                assert_eq!(document.category(), result.category, "{category:?}");
                assert!(!document.diagnostics().is_empty(), "{category:?}");
                if !matches!(category, Category::Refusal | Category::Unsupported) {
                    assert_eq!(result.category, Category::InternalFailure, "{category:?}");
                }
                if format != OutputFormat::Json {
                    assert!(result.text_output.is_some(), "{category:?} {format:?}");
                }

                let mut messaged = CommandResult::failure(category, "driver message");
                messaged.diagnostic_on_stderr = true;
                let result = finalize(messaged, Verb::Analyze, format);
                let document = result.document.as_ref().expect("an outcome document");
                assert_eq!(document.category(), result.category, "{category:?}");
                let code = document.diagnostics()[0].code();
                match category {
                    Category::Refusal => assert_eq!(code, "invalid-request"),
                    Category::Unsupported => assert_eq!(code, "unsupported_operation"),
                    _ => {
                        assert_eq!(result.category, Category::InternalFailure);
                        assert_eq!(code, "runtime_invariant");
                    }
                }
            }
        }
    }

    use super::{
        analyze_text, apply_command_limits, base_command_limits, unusable_counterexample_line,
        LimitOverrides, UnusableCounterexample, Verb as LimitVerb,
    };
    use fsl_command::command::{CommandLimits, MonitorPreparationLimits};
    use fsl_foundation::Setting;

    fn parsed(operands: &[&str]) -> LimitOverrides {
        let operands: Vec<String> = operands
            .iter()
            .map(|operand| (*operand).to_owned())
            .collect();
        LimitOverrides::parse(&operands).expect("FSL parses the operands")
    }

    /// FR-003-AC-13: with no override `fsl monitor` passes 268435456 bytes as
    /// the storage and caller-count allowances.
    #[trace("TC-010", "FR-003-AC-13")]
    #[test]
    fn monitor_starts_at_the_published_preparation_defaults() {
        let limits = apply_command_limits(&parsed(&[]), base_command_limits(LimitVerb::Monitor))
            .expect("no override");
        assert_eq!(
            limits.preparation(),
            MonitorPreparationLimits {
                work: u64::MAX,
                storage: 268_435_456
            }
        );
    }

    /// FR-003-AC-12: each preparation operand changes only its own bound.
    #[trace("TC-010", "FR-003-AC-12")]
    #[test]
    fn each_preparation_operand_changes_only_its_bound() {
        let storage = apply_command_limits(
            &parsed(&["monitor.preparation_storage=125611543"]),
            base_command_limits(LimitVerb::Monitor),
        )
        .expect("monitor exposes the storage bound");
        assert_eq!(
            storage.preparation(),
            MonitorPreparationLimits {
                work: u64::MAX,
                storage: 125_611_543
            }
        );
    }

    /// FR-003-AC-12: a stage setting reaches the operation's own bound, and an
    /// operation never receives another operation's setting.
    #[trace("TC-010", "FR-003-AC-12")]
    #[test]
    fn a_setting_outside_the_operation_set_is_refused_before_preparation() {
        let analyze = apply_command_limits(
            &parsed(&["replay.input_bytes=7"]),
            base_command_limits(LimitVerb::Analyze),
        )
        .expect("analyze exposes the reader bound");
        assert_eq!(analyze.replay_input_bytes(), 7);
        let refusal = apply_command_limits(
            &parsed(&["monitor.preparation_storage=7"]),
            base_command_limits(LimitVerb::Analyze),
        )
        .expect_err("analyze does not prepare a monitor plan");
        assert!(
            refusal.to_string().starts_with(
                "limit setting `monitor.preparation_storage` is unavailable for the `analyze` operation; settings this command accepts, by stage: "
            ),
            "{refusal}"
        );
        assert!(CommandLimits::replay().exposes(Setting::ReplayInputBytes));
        assert!(!CommandLimits::analyze().exposes(Setting::MonitorPreparationSteps));
    }

    /// FR-022-AC-13: FSL's typed diagnostic prints one line with the fixed
    /// phrase of its reason and nothing else of the document.
    #[trace("TC-036", "FR-022-AC-13")]
    #[test]
    fn an_unusable_counterexample_prints_its_reason_phrase_after_the_item() {
        let cases = [
            (
                UnusableCounterexample::AssignmentNotClaimParameter,
                "assignment names a node that is not a claim parameter",
            ),
            (
                UnusableCounterexample::ClaimParameterUnassigned,
                "claim parameter has no assignment",
            ),
            (
                UnusableCounterexample::NodeIdUnresolved,
                "assignment node id does not resolve in the package",
            ),
            (
                UnusableCounterexample::PackageGraphUnreadable,
                "package graph is unreadable",
            ),
            (
                UnusableCounterexample::ParameterValueKindMismatch,
                "assignment value has the wrong kind for its claim parameter",
            ),
        ];
        for (reason, phrase) in cases {
            let diagnostic = serde_json::json!({
                "code": "invalid_result", "cause": "invalid-value", "reason": reason.as_str()
            });
            let expected = format!(
                "  diagnostic: invalid_result/invalid-value: provider counterexample unusable [{}]: {phrase}",
                reason.as_str()
            );
            assert_eq!(
                unusable_counterexample_line(&diagnostic).as_deref(),
                Some(expected.as_str())
            );
            let document = serde_json::json!({"items": [{
                "request_index": 0, "claim_name": "Three",
                "record": {"result": "inconclusive", "cause": {"kind": "replay-parity"}},
                "diagnostics": [diagnostic]
            }]});
            assert_eq!(
                analyze_text(
                    &document,
                    Category::Inconclusive,
                    &fsl_inspect::RenderSources::from_sources([]),
                ),
                format!("0 Three inconclusive replay-parity\n{expected}\ninconclusive\n")
            );
        }
        let unknown = serde_json::json!({
            "code": "invalid_result", "cause": "invalid-value", "reason": "provider said so"
        });
        assert_eq!(unusable_counterexample_line(&unknown), None);
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed assertion is the test failure report"
)]
#[path = "cli/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cli/request_override_route_tests.rs"]
mod request_override_route_tests;
#[cfg(test)]
#[path = "cli/request_override_tests.rs"]
mod request_override_tests;
