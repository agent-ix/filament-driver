// SPDX-License-Identifier: AGPL-3.0-or-later
//! The exact text of the CLI's help and refusal messages, checked through the
//! real binary.

use std::collections::BTreeSet;

use fsl_cli_contracts::{Captured, CliCase};
use ix_trace_rs::trace;

const VERBS: &str =
    "parse, format, check, compile, run, export, analyze, monitor, prove, replay, generate, inspect, version";

fn stderr_only(output: &Captured, expected: &str) {
    assert_eq!(output.0.status.code(), Some(20), "{output:?}");
    assert!(output.0.stdout.is_empty(), "{output:?}");
    assert_eq!(output.stderr_text().expect("text stderr"), expected);
}

fn message(output: &Captured) -> String {
    assert_eq!(output.0.status.code(), Some(20), "{output:?}");
    assert!(output.0.stderr.is_empty(), "{output:?}");
    let value = output.json().expect("one refusal document");
    let diagnostics = value["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1, "{value}");
    assert_eq!(diagnostics[0]["code"], "invalid-request", "{value}");
    diagnostics[0]["message"]
        .as_str()
        .expect("message")
        .to_owned()
}

/// Provenance: QSL-2932
#[trace("TC-049", "FR-002-AC-31")]
#[test]
fn an_unknown_verb_lists_the_verbs_and_a_misspelling_names_the_nearest(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    stderr_only(
        &case.run(&["bogus"])?,
        &format!("unknown verb `bogus`; verbs are {VERBS}; run `fsl --help` for usage\n"),
    );
    stderr_only(
        &case.run(&["chek", "--format", "json"])?,
        &format!(
            "unknown verb `chek`; did you mean `check`; verbs are {VERBS}; run `fsl --help` for usage\n"
        ),
    );
    Ok(())
}

/// Provenance: QSL-2932
#[trace("TC-049", "FR-002-AC-31")]
#[test]
fn an_unknown_option_names_the_nearest_option_and_lists_the_verbs_options(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    assert_eq!(
        message(&case.run(&["check", "--modle", "x", "a.fsl", "--format", "json"])?),
        "unknown check option `--modle`; did you mean `--model`; check accepts --markdown, --fences, --root, --alias, --module-root, --model, --library, --dependent-bytes, --limit, --integer-division, --extensions, --format"
    );
    assert_eq!(
        message(&case.run(&["run", "--engin", "jit", "r.json", "--format", "json"])?),
        "unknown run option `--engin`; did you mean `--engine`; run accepts --request-bytes, --dependent-bytes, --limit, --engine, --provider-config, --provider-limit, --clocks, --example, --format"
    );
    assert_eq!(
        message(&case.run(&["compile", "--bogus", "r.json", "--format", "json"])?),
        "unknown compile option `--bogus`; compile accepts --clocks, --output, --limit, --example, --format"
    );
    Ok(())
}

/// Provenance: QSL-2932
#[trace("TC-049", "FR-002-AC-31")]
#[test]
fn an_unknown_engine_lists_the_engines() -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    assert_eq!(
        message(&case.run(&["run", "--engine", "fast", "r.json", "--format", "json"])?),
        "unknown engine `fast`; engines are interpreter, aot, jit"
    );
    Ok(())
}

const SPINE_SETTINGS: &str = "s1 (input_bytes, tokens, nodes, work_units, diagnostics); model (declaration_records, derivation_facts, effective_declarations, dispatch_candidates, work_units, ancestor_steps, family_steps, sequence_maximum); intake (input_bytes); s3 (nodes, input_bytes, work_units, rational_bits, decimal_scale, decimal_literal_scale, decimal_literal_scale_total); dependency (libraries, import_edges, source_bytes); environment (ancestor_steps, work_units); identity (input_bytes); i2 (input_bytes, nodes, edges, occurrences, diagnostics, work_units, native_join_storage, read_storage_bytes); progress (covered_positions); emit (output_bytes, use_location_work_units, use_location_storage)";
const COMMAND_COMMON_SETTINGS: &str = "s1 (input_bytes, tokens, nodes, work_units, diagnostics); model (declaration_records, derivation_facts, effective_declarations, dispatch_candidates, work_units, ancestor_steps, family_steps, sequence_maximum); intake (input_bytes); s3 (nodes, input_bytes, work_units, rational_bits, decimal_scale, decimal_literal_scale, decimal_literal_scale_total); dependency (libraries, import_edges, source_bytes); environment (ancestor_steps, work_units); identity (input_bytes); i2 (input_bytes, nodes, edges, occurrences, diagnostics, work_units, native_join_storage, read_storage_bytes)";
const ACCOUNTING_SETTINGS: &str = "accounting (integer_bits, decimal_digits, scale_expansion, text_input_bytes, text_scalars, normalized_scalars, unit_edges, value_occurrences, work_units, result_units, projection_bytes)";
const LIBRARY_ADMISSION_SETTINGS: &str = "library (definitions, dependency_edges, artifact_bytes, single_artifact_bytes); admission (population_members, work_units, ancestor_steps)";
const EXPORT_EXTRA_SETTINGS: &str = "; export (output_bytes, nodes, work_units)";

fn replay_settings() -> String {
    format!(
        "{COMMAND_COMMON_SETTINGS}; emit (output_bytes, use_location_work_units, use_location_storage); {LIBRARY_ADMISSION_SETTINGS}; observation (input_bytes, objects, values); replay (input_bytes); model_check (max_states, max_transitions, max_automaton_states); {ACCOUNTING_SETTINGS}"
    )
}

fn unknown_setting(listing: &str) -> String {
    format!(
        "`--limit foo=1` names no setting; a setting is <stage>.<name>, and the settings are {listing}"
    )
}

/// Provenance: QSL-2932
#[trace("TC-049", "FR-002-AC-31")]
#[test]
fn an_unknown_limit_setting_lists_only_what_the_verb_accepts(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    case.write("a.fsl", b"x")?;
    case.write("r.json", b"{}")?;
    let json = |verb: &str, operands: &[&str]| {
        let mut args = vec![verb];
        args.extend_from_slice(operands);
        args.extend(["--limit", "foo=1", "--format", "json"]);
        case.run(&args)
    };
    assert_eq!(
        message(&json("check", &["a.fsl"])?),
        unknown_setting(SPINE_SETTINGS)
    );
    assert_eq!(
        message(&json("compile", &["r.json"])?),
        unknown_setting(SPINE_SETTINGS)
    );
    run_lists_every_supported_setting()?;
    assert_eq!(
        message(&json("export", &["r.json"])?),
        unknown_setting(&format!("{SPINE_SETTINGS}{EXPORT_EXTRA_SETTINGS}"))
    );
    assert_eq!(
        message(&json("replay", &["r.json"])?),
        unknown_setting(&replay_settings())
    );
    Ok(())
}

// The settings FSL FR-255 "Lifecycle caller-limit coverage" gives `analyze`
// and `monitor`, written out by hand from that section at the selected cohort,
// one stage per row. The section gives no
// listing order, so the listing is compared as a set. `smt.*` is left out: the
// section says neither verb accepts it yet.
// The cohort also lacks the declared spill-memory caller setting (QSL-4752).
// These exact listings cover the implemented surface, not all FR-255 coverage.
// `projection_bytes` is the eleventh shared accounting counter (FR-100-AC-13),
// resolved through the same accounting interface as the other ten.
//
// One rule for both verbs: the listing names every setting the section gives the
// request ("The listing of the settings `analyze` and `monitor` accept names
// every one of them"). `analyze` takes the analysis-item settings as a verb
// (FR-255-AC-49). `monitor` takes them only beside provider-routed `items`, so
// its request has `items`. Its request has no `target`, so
// `monitor.max_activations` is operation-unavailable. With a target it is a
// required caller value with no published default, and the section does not say
// how a listing names it before the caller sets it.

/// The source, package, admission, evidence and accounting settings both
/// verbs accept.
const SHARED_BY_ANALYZE_AND_MONITOR: &[(&str, &str)] = &[
    ("s1", "input_bytes tokens nodes work_units diagnostics"),
    ("s3", "nodes input_bytes work_units rational_bits decimal_scale decimal_literal_scale decimal_literal_scale_total"),
    ("environment", "ancestor_steps work_units"),
    ("model", "declaration_records sequence_maximum derivation_facts effective_declarations dispatch_candidates work_units ancestor_steps family_steps"),
    ("admission", "population_members work_units ancestor_steps"),
    ("observation", "input_bytes objects values"),
    ("identity", "input_bytes"),
    ("i2", "input_bytes nodes edges occurrences diagnostics work_units native_join_storage read_storage_bytes"),
    ("accounting", "integer_bits decimal_digits scale_expansion text_input_bytes text_scalars normalized_scalars unit_edges value_occurrences work_units result_units projection_bytes"),
    ("dependency", "libraries import_edges source_bytes"),
    ("library", "definitions dependency_edges artifact_bytes single_artifact_bytes"),
    ("intake", "input_bytes"),
];

/// The settings analysis items consume.
const ANALYSIS_ITEM_SETTINGS: &[(&str, &str)] = &[
    ("emit", "output_bytes use_location_work_units use_location_storage"),
    ("expansion", "max_candidates"),
    ("simulation", "max_steps"),
    ("model_check", "max_states max_transitions max_automaton_states witness_samples max_walk_steps max_witness_set max_relation_tuples max_live_instances max_store_buffer max_messages"),
    ("exact_prob", "max_states max_transitions max_automaton_states max_iterations precision_bits max_precision_bits max_rational_bits max_policy_iterations max_witness_paths max_clocks max_clock_scale max_clock_cap"),
    ("statistical", "max_samples max_draws max_cycle_steps max_sample_steps"),
    ("zone_check", "max_symbolic_states max_symbolic_transitions max_automaton_states max_zone_bytes max_check_work"),
    ("analysis", "retained_bytes"),
    ("schedule", "max_demand_points"),
    ("hybrid", "max_solver_steps max_solver_time"),
    ("smt_encoding", "max_constants max_applications max_monitor_atoms max_monitor_states max_candidates max_script_bytes"),
    ("certificate_check", "max_certificate_edges max_certificate_bytes max_working_bytes max_rank"),
];

const ANALYZE_OWN_SETTINGS: &[(&str, &str)] = &[("replay", "input_bytes")];

const MONITOR_OWN_SETTINGS: &[(&str, &str)] = &[
    (
        "monitor",
        "max_window_values retained_positions retained_identities preparation_work_units preparation_storage",
    ),
    ("progress", "covered_positions"),
];

// The interpreter's verb-wide union also admits the evidence route and the
// monitor's caller-required activation bound, without granting them to other
// routes. Preparation belongs only to a JIT source call.
const RUN_ADDITIONAL_SETTINGS: &[(&str, &str)] = &[
    ("export", "output_bytes nodes work_units"),
    (
        "export_evidence",
        "max_wall_time max_memory max_output max_artifact",
    ),
    ("monitor", "max_activations"),
];

fn run_lists_every_supported_setting() -> Result<(), Box<dyn std::error::Error>> {
    lists_exactly(
        "run",
        "{}",
        &[
            SHARED_BY_ANALYZE_AND_MONITOR,
            ANALYSIS_ITEM_SETTINGS,
            ANALYZE_OWN_SETTINGS,
            MONITOR_OWN_SETTINGS,
            RUN_ADDITIONAL_SETTINGS,
        ],
    )
}

/// Check that `verb`'s unknown-setting refusal over `request` lists exactly the
/// settings of `required`.
fn lists_exactly(
    verb: &str,
    request: &str,
    required: &[&[(&str, &str)]],
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    case.write("r.json", request.as_bytes())?;
    let text = message(&case.run(&[verb, "r.json", "--limit", "foo=1", "--format", "json"])?);
    let listing = text
        .strip_prefix(&unknown_setting(""))
        .expect("the unknown-setting refusal");
    let mut listed = BTreeSet::new();
    for group in listing.split("; ") {
        let (stage, names) = group.split_once(" (").expect("stage (names)");
        for name in names.strip_suffix(')').expect("stage (names)").split(", ") {
            assert!(listed.insert(format!("{stage}.{name}")), "twice: {text}");
        }
    }
    let required: BTreeSet<String> = required
        .iter()
        .flat_map(|rows| rows.iter())
        .flat_map(|(stage, names)| {
            names
                .split_whitespace()
                .map(move |name| format!("{stage}.{name}"))
        })
        .collect();
    let missing: Vec<_> = required.difference(&listed).collect();
    let extra: Vec<_> = listed.difference(&required).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{verb}: missing {missing:?}; not given by FR-255 {extra:?}"
    );
    Ok(())
}

#[trace("TC-049", "FR-002-AC-31", "FR-003-AC-12", "FSL-FR-255-AC-24")]
#[test]
fn analyze_lists_every_supported_lifecycle_limit_setting() -> Result<(), Box<dyn std::error::Error>>
{
    lists_exactly(
        "analyze",
        "{}",
        &[
            SHARED_BY_ANALYZE_AND_MONITOR,
            ANALYSIS_ITEM_SETTINGS,
            ANALYZE_OWN_SETTINGS,
        ],
    )
}

/// A `native-monitor/1` request with provider-routed `items` and no `target`.
const MONITOR_REQUEST_WITH_ITEMS: &str = r#"{"format":"native-monitor/1","request":{
"models":[],"program":{"source":{"file":"load.fsl","authority":"contracts","identity":"load",
"document":"Load","formal_revision":1}},"clauses":[{"name":"StaysLow"}],"trace":{"kind":"finite"},
"items":[{"claim":"Nonnegative","kind":"value-validity"}]}}"#;

#[trace("TC-049", "FR-002-AC-31", "FR-003-AC-12", "FSL-FR-255-AC-24")]
#[test]
fn monitor_lists_every_supported_lifecycle_limit_setting() -> Result<(), Box<dyn std::error::Error>>
{
    lists_exactly(
        "monitor",
        MONITOR_REQUEST_WITH_ITEMS,
        &[
            SHARED_BY_ANALYZE_AND_MONITOR,
            ANALYSIS_ITEM_SETTINGS,
            MONITOR_OWN_SETTINGS,
        ],
    )
}

/// Provenance: QSL-2932
#[trace("TC-049", "FR-002-AC-31", "FR-003-AC-5")]
#[test]
fn a_setting_the_verb_cannot_apply_is_named_with_the_settings_it_accepts(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    case.write("a.fsl", b"x")?;
    case.write("r.json", b"{}")?;
    for (verb, path, setting, accepted) in [
        (
            "check",
            "a.fsl",
            "admission.work_units",
            SPINE_SETTINGS.to_owned(),
        ),
        (
            "compile",
            "r.json",
            "admission.work_units",
            SPINE_SETTINGS.to_owned(),
        ),
        (
            "export",
            "r.json",
            "admission.work_units",
            format!("{SPINE_SETTINGS}{EXPORT_EXTRA_SETTINGS}"),
        ),
        (
            "replay",
            "r.json",
            "monitor.max_window_values",
            replay_settings(),
        ),
    ] {
        let operand = format!("{setting}=5");
        assert_eq!(
            message(&case.run(&[verb, path, "--limit", &operand, "--format", "json"])?),
            format!(
                "limit setting `{setting}` is unavailable for the `{verb}` operation; settings this command accepts, by stage: {accepted}"
            ),
            "{verb}"
        );
    }
    // Run names the unavailable setting without appending its verb-wide union.
    // Check that union independently through its unknown-setting diagnostic.
    assert_eq!(
        message(&case.run(&[
            "run",
            "r.json",
            "--limit",
            "prepare.compile_work_units=5",
            "--format",
            "json"
        ])?),
        "limit setting `prepare.compile_work_units` is unavailable for the `run` operation"
    );
    run_lists_every_supported_setting()?;
    Ok(())
}

/// Provenance: QSL-2931
#[trace("TC-049", "FR-002-AC-32")]
#[test]
fn help_with_a_verb_prints_that_verbs_help() -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    for verb in [
        "parse", "format", "check", "compile", "run", "export", "analyze", "monitor", "replay",
        "inspect",
    ] {
        let flagged = case.run(&[verb, "--help"])?;
        let worded = case.run(&["help", verb])?;
        assert_eq!(worded.0.status.code(), Some(0), "{worded:?}");
        assert!(worded.0.stderr.is_empty(), "{worded:?}");
        assert_eq!(worded.0.stdout, flagged.0.stdout, "{verb}");
        assert!(worded
            .stdout_text()?
            .starts_with(&format!("Usage: fsl {verb} ")));
    }
    stderr_only(
        &case.run(&["help", "bogus"])?,
        &format!("unknown verb `bogus`; verbs are {VERBS}; run `fsl --help` for usage\n"),
    );
    Ok(())
}

/// Provenance: QSL-2931
#[trace("TC-049", "FR-002-AC-32")]
#[test]
fn root_help_describes_each_verb_the_operands_and_the_exit_codes(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    let output = case.run::<&str>(&["--help"])?;
    assert_eq!(output.0.status.code(), Some(0), "{output:?}");
    let text = output.stdout_text()?;
    for line in [
        "  parse      Parses a source file and reports its outcome; needs <authority> <identity> <source-path>. Output is text by default; --format json selects JSON.\n",
        "  format     Writes a source file reformatted; needs <authority> <identity> <source-path>.\n",
        "  check      Checks a source file and reports its diagnostics; needs <source-path>, and --model for each import. Use --fences for named artifacts. Output is text by default; --format json selects JSON.\n",
        "  compile    Checks a native-compile/1 request file and builds its package; needs <request-file>, --output writes the package. Output is text by default; --format json selects JSON.\n",
        "  run        Runs a native-run/1 request file; needs <request-file>. Output is text by default; --format json selects JSON.\n",
    ] {
        assert!(text.contains(line), "missing {line:?} in {text}");
    }
    assert!(
        text.ends_with(
            "\nOperands:
  <authority> <identity>  Labels that name the source in diagnostics and outcome documents,
                         for example `example example:shop/orders`. `check <source-path>`
                         labels the source with authority `filament` and the path as identity.
  --model <identity>=<file>
                         Supplies an imported model. <identity> is the string in the
                         source's model line, such as `example/shop`; <file> is its source.
  <request-file>          A JSON request; its `format` member names the request kind,
                         such as native-run/1.

Exit codes:
  0   success
  10  the result is a violation or undefined
  11  a finite observation window did not decide the result
  20  refused: the command line, a file or the request was not accepted
  21  unsupported: this build does not route that operation
  22  incomplete or inconclusive: a limit, timeout or cancellation stopped it,
      or it was neither proved nor refuted
  30  internal failure
"
        ),
        "{text}"
    );
    Ok(())
}

/// Trace: FR-002-AC-30
/// Provenance: QSL-2929
#[cfg(unix)]
#[test]
fn a_non_utf8_argument_after_a_verb_is_refused_on_stdout_a_non_utf8_verb_on_stderr(
) -> Result<(), Box<dyn std::error::Error>> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let case = CliCase::from_environment()?;
    let bad = OsString::from_vec(vec![0xff]);

    let output = case.run(&[OsString::from("run"), bad.clone()])?;
    assert_eq!(output.0.status.code(), Some(20), "{output:?}");
    assert!(output.0.stderr.is_empty(), "{output:?}");
    assert_eq!(
        output.stdout_text()?,
        "run: refusal (exit 20)\n<no-source>: io-error: cannot access \u{fffd}: No such file or directory (os error 2)\n  hint: Check that the path exists and that the process can read or write it.\n"
    );

    stderr_only(&case.run(&[bad])?, "command must be valid UTF-8\n");
    Ok(())
}

/// Provenance: QSL-2931
#[trace("FR-002-AC-25", "FR-002-AC-32")]
#[test]
fn help_for_routed_prove_and_generate_names_the_request_and_accepted_options(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    for (verb, options) in [
        (
            "prove",
            "  --limit name=value (repeatable)\n  --provider-config <path>\n  --provider-limit name=value (repeatable)\n  --require-certified\n  --format text|json\n",
        ),
        (
            "generate",
            "  --output <directory>\n  --limit name=value (repeatable)\n  --provider-config <path>\n  --provider-limit name=value (repeatable)\n  --format text|json\n",
        ),
    ] {
        let expected = format!(
            "Usage: fsl {verb} [options] <request-file>\n\n{verb} options:\n{options}"
        );
        for args in [vec![verb, "--help"], vec![verb, "-h"], vec!["help", verb]] {
            let output = case.run(&args)?;
            assert_eq!(output.0.status.code(), Some(0), "{args:?} {output:?}");
            assert!(output.0.stderr.is_empty(), "{args:?} {output:?}");
            assert_eq!(output.stdout_text()?, expected, "{args:?}");
        }
    }
    Ok(())
}

/// Provenance: QSL-2931
#[trace("TC-049", "FR-002-AC-32")]
#[test]
fn help_with_a_non_verb_or_extra_words_refuses_on_stderr() -> Result<(), Box<dyn std::error::Error>>
{
    let case = CliCase::from_environment()?;
    stderr_only(
        &case.run(&["help", "--format", "json"])?,
        &format!("unknown verb `--format`; verbs are {VERBS}; run `fsl --help` for usage\n"),
    );
    stderr_only(
        &case.run(&["help", "run", "extra"])?,
        "help takes at most one verb\n",
    );
    Ok(())
}

#[trace("TC-049", "FR-002-AC-33")]
#[test]
fn render_is_an_unknown_verb_with_no_suggestion_in_every_spelling(
) -> Result<(), Box<dyn std::error::Error>> {
    let case = CliCase::from_environment()?;
    for args in [
        vec!["render"],
        vec!["render", "--format", "json"],
        vec!["render", "--help"],
        vec!["help", "render"],
    ] {
        stderr_only(
            &case.run(&args)?,
            "unknown verb `render`; verbs are parse, format, check, compile, run, export, analyze, monitor, prove, replay, generate, inspect, version; run `fsl --help` for usage\n",
        );
    }
    Ok(())
}
