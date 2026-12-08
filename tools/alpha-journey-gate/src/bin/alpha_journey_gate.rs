//! Execute the alpha install and tutorial journeys in a container or on the host.

use ix_trace_rs::implements;
use serde_json::Value;
use std::collections::{hash_map::Entry, HashMap};
use std::env;
use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

const INSTALL_PAGE: &str = "src/content/docs/fsl/guides/set-up-your-environment.md";
const INSTALL_STEPS: &str = "install-test/steps.md";
const TUTORIAL_DIR: &str = "src/content/docs/fsl/tutorials";
const REFINEMENT_PAGE: &str = "src/content/docs/fsl/learn/refinement.md";
const MODEL_GENERATOR_PREFIX: &str = "node tools/model.mjs ";
const WRITE_A_MODEL_PAGE: &str = "src/content/docs/fsl/guides/write-a-model.md";
const RELEASED_ARCHIVE_DOCS_COMMIT: &str = "e97efc3b6131c745b099432b333b854b6f9d8569";
const RELEASED_ARCHIVE_EXAMPLES_COMMIT: &str = "f9fa95608c9b436dfb384d8a8ffe0c6f35f1c04c";
const RELEASED_ARCHIVE_VERSION: &str = "0.2.0";
const HOST_INSTALL_SKIPS: &str = "prerequisites,build-tools,rust,driver-target,driver-download,driver-verify,driver-source,clone,check-release,check-source";
const STRANGER_REPLAY_CASE_ID: &str = "refinement-charge-twice";
const STRANGER_REPLAY_RULE: &str = "DuplicateChargesAgain";
const STRANGER_REPLAY_COMMAND: &str = "analyze requests/analyze/client-charges-twice.json";

#[derive(Debug, PartialEq, Eq)]
enum OutputView {
    Summary,
    Fields(Vec<String>),
}

struct Container(String);

impl Drop for Container {
    #[implements("FR-031-AC-3")]
    fn drop(&mut self) {
        let _ = run_bounded(
            Command::new("docker")
                .args(["rm", "-f", &self.0])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
            Duration::from_secs(10),
        );
    }
}

#[derive(Debug)]
struct Example {
    page: PathBuf,
    line: usize,
    id: String,
    system: String,
    kind: ExampleKind,
    show: Vec<String>,
    view: OutputView,
}

#[derive(Debug, PartialEq, Eq)]
enum ExampleKind {
    Command,
    Output,
    Source,
}

#[derive(Debug)]
struct Case {
    rule: String,
    command: String,
    file: String,
    status: String,
    expected_exit: i32,
}

#[derive(Debug)]
struct LiteralCommand {
    page: PathBuf,
    system: String,
    command: String,
    expected: String,
    expected_exit: i32,
    line: usize,
}

#[derive(Debug)]
struct ParseIssue {
    page: PathBuf,
    line: usize,
    reason: String,
}

#[derive(Debug)]
struct AllowedSkip {
    page: PathBuf,
    line: usize,
    reason: String,
}

#[derive(Debug)]
struct FileExcerpt {
    page: PathBuf,
    line: usize,
    system: String,
    text: String,
}

#[implements("FR-031-AC-1", "FR-031-AC-3")]
fn main() {
    if env::args().any(|argument| argument == "--help" || argument == "-h") {
        println!(
            "alpha-journey-gate --docs PATH --examples PATH [--fsl-binary PATH] [--released-binary PATH] [--released-archive PATH --expected-fsl-revision REVISION] [--base-image IMAGE]\n\
             Stranger install: alpha-journey-gate --stranger-release TAG --examples PATH --expected-version VERSION --expected-fsl-revision REVISION\n\
             Acceptance defaults to ubuntu:26.04; pass --base-image ubuntu:24.04 for local candidates built on Ubuntu 24.04.\n\
             --released-archive runs the pinned install and write-a-model journey on macOS from that archive.\n\
             The install and tutorial routes are covered. The install page's source-build route is not covered."
        );
        return;
    }
    if let Err(error) = run() {
        eprintln!("alpha journey gate: {error}");
        std::process::exit(1);
    }
}

#[implements("FR-031-AC-1", "FR-031-AC-3", "FR-031-AC-4")]
fn run_stranger_release(args: &[String]) -> Result<(), String> {
    let mut values = HashMap::new();
    let mut pairs = args.iter();
    while let Some(key) = pairs.next() {
        if !matches!(
            key.as_str(),
            "--stranger-release" | "--examples" | "--expected-version" | "--expected-fsl-revision"
        ) {
            return Err(format!("unsupported stranger install argument {key}"));
        }
        let value = pairs
            .next()
            .ok_or_else(|| format!("missing value after {key}"))?;
        if values.insert(key.as_str(), value.as_str()).is_some() {
            return Err(format!("duplicate argument {key}"));
        }
    }
    let required = |key| {
        values
            .get(key)
            .copied()
            .ok_or_else(|| format!("missing {key}"))
    };
    let tag = required("--stranger-release")?;
    let version = required("--expected-version")?;
    let revision = required("--expected-fsl-revision")?;
    let examples = Path::new(required("--examples")?);
    let script = stranger_install_script(
        &read(&examples.join(INSTALL_STEPS))?,
        tag,
        version,
        revision,
    )?;
    let shop = examples.join("examples/shop");
    let case = stranger_replay_case(&read(&shop.join("example.toml"))?)?;
    println!("stranger release: {tag}; expected version: {version}; FSL revision: {revision}");
    println!("examples commit: {}", git_commit(examples)?);
    let docker_config = TemporaryDirectory::create("fsl-stranger-docker")?;
    let output = Command::new("docker")
        .env("DOCKER_CONFIG", docker_config.path())
        .args(["run", "-d", "--rm", "ubuntu:26.04", "sleep", "infinity"])
        .output()
        .map_err(|error| format!("start stranger container: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "start stranger container: {}",
            stderr_text(&output)
        ));
    }
    let container = Container(stdout_text(&output).trim().to_owned());
    if container.0.is_empty() {
        return Err("docker returned an empty container id".to_owned());
    }
    let limit = Duration::from_secs(300);
    execute_stranger_script(&container, &script, limit)?;
    stage_stranger_examples(&container, &shop, limit)?;
    let replay = run_stranger_replay(&container, &case, limit)?;
    println!(
        "PASS stranger release {tag}: anonymous install, checksum, both executables, exact version/revision, fsl check, {} exit {}, replay {}",
        STRANGER_REPLAY_CASE_ID, case.expected_exit, replay
    );
    Ok(())
}

#[implements("FR-031-AC-4")]
fn stranger_replay_case(manifest: &str) -> Result<Case, String> {
    let mut cases = manifest_cases(manifest);
    let case = cases
        .remove(STRANGER_REPLAY_CASE_ID)
        .ok_or_else(|| format!("missing running example case {STRANGER_REPLAY_CASE_ID}"))?;
    if case.status != "running"
        || case.rule != STRANGER_REPLAY_RULE
        || case.command != STRANGER_REPLAY_COMMAND
    {
        return Err(format!(
            "examples case {STRANGER_REPLAY_CASE_ID} must be running rule {STRANGER_REPLAY_RULE} with command `{STRANGER_REPLAY_COMMAND}`"
        ));
    }
    Ok(case)
}

#[implements("FR-031-AC-3")]
fn run_bounded(command: &mut Command, limit: Duration) -> Result<ExitStatus, String> {
    let child = command
        .spawn()
        .map_err(|error| format!("spawn bounded command: {error}"))?;
    wait_bounded(child, limit)
}

#[implements("FR-031-AC-3")]
fn wait_bounded(mut child: Child, limit: Duration) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => {
                let kill = child.kill();
                let reap = child.wait();
                kill.map_err(|error| format!("terminate bounded command: {error}"))?;
                reap.map_err(|error| format!("reap bounded command: {error}"))?;
                return Err(match result {
                    Err(error) => format!("poll bounded command: {error}"),
                    _ => format!("command exceeded deadline of {limit:?}"),
                });
            }
        }
    }
}

#[implements("FR-031-AC-1", "FR-031-AC-3", "FR-031-AC-4")]
fn execute_stranger_script(
    container: &Container,
    script: &str,
    limit: Duration,
) -> Result<(), String> {
    let input = TemporaryDirectory::create("fsl-stranger-script")?;
    let path = input.path().join("install.sh");
    fs::write(&path, script).map_err(|error| format!("write install script: {error}"))?;
    let stdin = fs::File::open(&path).map_err(|error| format!("open install script: {error}"))?;
    let timeout = format!("{}s", limit.as_secs_f64());
    let status = run_bounded(
        Command::new("docker")
            .args([
                "exec",
                "-i",
                &container.0,
                "timeout",
                "--kill-after=1s",
                &timeout,
                "env",
                "-i",
                "HOME=/tmp/fsl-stranger",
                "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                "bash",
                "-se",
            ])
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit()),
        limit + Duration::from_secs(2),
    )?;
    if !status.success() {
        return Err(format!("stranger install failed: {status}"));
    }
    Ok(())
}

#[implements("FR-031-AC-4")]
fn stage_stranger_examples(
    container: &Container,
    shop: &Path,
    limit: Duration,
) -> Result<(), String> {
    let shop = shop
        .canonicalize()
        .map_err(|error| format!("resolve examples/shop: {error}"))?;
    if !shop.is_dir() {
        return Err(format!("{} is not a directory", shop.display()));
    }
    let destination = format!("{}:/tmp/fsl-stranger/", container.0);
    let status = run_bounded(
        Command::new("docker")
            .arg("cp")
            .arg(&shop)
            .arg(destination)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit()),
        limit,
    )?;
    if !status.success() {
        return Err(format!(
            "stage examples/shop into stranger container: {status}"
        ));
    }
    Ok(())
}

#[implements("FR-031-AC-4")]
fn run_stranger_replay(
    container: &Container,
    case: &Case,
    limit: Duration,
) -> Result<Value, String> {
    let command_args = case.command.split_ascii_whitespace().collect::<Vec<_>>();
    if command_args != ["analyze", "requests/analyze/client-charges-twice.json"] {
        return Err(format!(
            "unsupported examples case command `{}`",
            case.command
        ));
    }
    let script = r#"set -euo pipefail
cd /tmp/fsl-stranger/shop
set +e
fsl "$@" --format json > /tmp/fsl-stranger/replay-output.json
status=$?
printf '%s\n' "$status" > /tmp/fsl-stranger/replay-exit-status
exit 0
"#;
    let timeout = format!("{}s", limit.as_secs_f64());
    let mut command = Command::new("docker");
    command.args([
        "exec",
        &container.0,
        "timeout",
        "--kill-after=1s",
        &timeout,
        "env",
        "-i",
        "HOME=/tmp/fsl-stranger",
        "PATH=/tmp/fsl-stranger/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        "bash",
        "-c",
        script,
        "fsl",
    ]);
    command.args(command_args);
    let status = run_bounded(
        command.stdout(Stdio::null()).stderr(Stdio::inherit()),
        limit + Duration::from_secs(2),
    )?;
    if !status.success() {
        return Err(format!("run installed fsl example: {status}"));
    }

    let output_dir = TemporaryDirectory::create("fsl-stranger-replay")?;
    let output_path = output_dir.path().join("replay-output.json");
    let status_path = output_dir.path().join("replay-exit-status");
    copy_from_stranger_container(
        container,
        "/tmp/fsl-stranger/replay-output.json",
        &output_path,
        limit,
    )?;
    copy_from_stranger_container(
        container,
        "/tmp/fsl-stranger/replay-exit-status",
        &status_path,
        limit,
    )?;
    let actual_status = read(&status_path)?
        .trim()
        .parse::<i32>()
        .map_err(|error| format!("invalid example exit status: {error}"))?;
    if actual_status != case.expected_exit {
        return Err(format!(
            "example {} exited {actual_status}, expected {}",
            STRANGER_REPLAY_CASE_ID, case.expected_exit
        ));
    }
    require_reproduced_replay(&read(&output_path)?, &case.rule)
}

#[implements("FR-031-AC-4")]
fn copy_from_stranger_container(
    container: &Container,
    source: &str,
    destination: &Path,
    limit: Duration,
) -> Result<(), String> {
    let source = format!("{}:{source}", container.0);
    let status = run_bounded(
        Command::new("docker")
            .arg("cp")
            .arg(source)
            .arg(destination)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit()),
        limit,
    )?;
    if !status.success() {
        return Err(format!(
            "copy stranger replay result from container: {status}"
        ));
    }
    Ok(())
}

#[implements("FR-031-AC-4")]
fn require_reproduced_replay(output: &str, rule: &str) -> Result<Value, String> {
    let output = serde_json::from_str::<Value>(output)
        .map_err(|error| format!("parse actual example output as JSON: {error}"))?;
    let items = output
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "actual example output has no items array".to_owned())?;
    let matches = items
        .iter()
        .filter(|item| item.get("claim_name").and_then(Value::as_str) == Some(rule))
        .collect::<Vec<_>>();
    let [item] = matches.as_slice() else {
        return Err(format!(
            "actual example output must contain exactly one {rule} item"
        ));
    };
    let replay = item
        .get("replay")
        .ok_or_else(|| format!("actual {rule} item has no replay result"))?;
    if replay.get("status").and_then(Value::as_str) != Some("reproduced-with-evaluated-witness") {
        return Err(format!(
            "actual {rule} replay status is not reproduced-with-evaluated-witness"
        ));
    }
    if replay
        .get("target")
        .and_then(|target| target.get("refinement"))
        .and_then(Value::as_str)
        != Some(rule)
    {
        return Err(format!(
            "actual replay result does not target refinement {rule}"
        ));
    }
    Ok(replay.clone())
}

#[implements("FR-031-AC-1", "FR-031-AC-2", "FR-031-AC-3")]
fn stranger_install_script(
    source: &str,
    tag: &str,
    version: &str,
    revision: &str,
) -> Result<String, String> {
    if !tag.starts_with('v')
        || tag.len() < 2
        || !tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        return Err("release tag must start with v and contain only letters, digits, dots, underscores or hyphens".to_owned());
    }
    if tag.strip_prefix('v') != Some(version) || !is_full_revision(revision) {
        return Err(
            "expected version must match the release tag; revision must be a full 40-character SHA"
                .to_owned(),
        );
    }
    let mut blocks = step_blocks(source);
    let target = blocks
        .get_mut("driver-target")
        .ok_or_else(|| "missing install step driver-target".to_owned())?;
    let latest = "$repo/releases/latest";
    if target.matches(latest).count() != 1 {
        return Err(
            "driver-target must select exactly one documented latest release URL".to_owned(),
        );
    }
    *target = target.replace(latest, &format!("$repo/releases/tag/{tag}"));
    let ids = [
        "prerequisites",
        "driver-target",
        "driver-download",
        "driver-verify",
        "driver-install",
    ]
    .map(str::to_owned);
    let install = assemble_install_script(&ids, &blocks, Path::new(INSTALL_STEPS))?;
    Ok(format!(
        r#"set -eEuo pipefail
mkdir -p "$HOME"
cd "$HOME"
{install}
test -x "$HOME/.local/bin/fsl"
test -x "$HOME/.local/bin/fsl-plugin-launch"
printf '%s\n' '{version}' 'FSL revision: {revision}' > expected-version
fsl --version > actual-version 2> version-stderr
cmp expected-version actual-version
test ! -s version-stderr
cat > stranger.fsl <<'FSL_SOURCE'
language "ix:native" edition "1-draft";
profile v = "filament.value.complete/v1";
function yes using v(): Boolean pure {{ true }}
FSL_SOURCE
fsl check stranger.fsl
"#
    ))
}

#[derive(Default)]
struct GateStats {
    checked: usize,
    tutorial_commands: usize,
    failures: usize,
    skips: usize,
}

#[implements("FR-031-AC-1", "FR-031-AC-3")]
fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--stranger-release") {
        return run_stranger_release(&args);
    }
    let mut stats = GateStats::default();
    let result = run_inner(&mut stats);
    if let Err(error) = result {
        stats.failures += 1;
        fail_line(Path::new("gate"), "journey setup", "completed", &error);
    }
    if stats.tutorial_commands == 0 {
        stats.failures += 1;
        fail_line(
            Path::new("gate"),
            "tutorial coverage",
            "at least one tutorial command checked",
            "zero commands checked",
        );
    }
    println!(
        "journey gate: {} checked, {} failed, {} skipped",
        stats.checked, stats.failures, stats.skips
    );
    if stats.tutorial_commands == 0 {
        return Err("zero tutorial commands were checked".to_owned());
    }
    if stats.failures != 0 {
        return Err("one or more install/tutorial checks failed".to_owned());
    }
    Ok(())
}

#[implements("FR-030-AC-1")]
fn run_inner(stats: &mut GateStats) -> Result<(), String> {
    let (
        docs,
        examples,
        candidate,
        released_binary,
        released_archive,
        expected_revision,
        base_image,
    ) = arguments()?;
    if let Some(archive) = released_archive.as_deref() {
        let expected_revision = expected_revision
            .as_deref()
            .expect("arguments require a revision for a released archive");
        return run_host_archive_journey(stats, &docs, &examples, archive, expected_revision);
    }
    let docs_commit = git_commit(&docs)?;
    let examples_commit = git_commit(&examples)?;
    println!("docs commit: {docs_commit}");
    println!("examples commit: {examples_commit}");
    let install_page_path = docs.join(INSTALL_PAGE);
    let install_page = read(&install_page_path)?;
    let install_source = read(&examples.join(INSTALL_STEPS))?;
    let install_steps = step_blocks(&install_source);
    let selected_steps = install_step_ids(&install_page, candidate.is_some());
    let install_script =
        assemble_install_script(&selected_steps, &install_steps, &install_page_path);
    let expected_version_output = expected_version_output(&install_page);
    let expected_version = expected_version_output
        .as_ref()
        .and_then(|lines| lines.first().cloned())
        .or_else(|| expected_version(&install_page))
        .ok_or_else(|| {
            format!(
                "{} does not state the expected fsl version",
                install_page_path.display()
            )
        })?;
    if candidate.is_some() {
        stats.skips += 1;
        println!("SKIP released-artifact check: candidate binary");
    } else if let Some(released_binary) = released_binary.as_deref() {
        stats.checked += 1;
        if let Err(error) = check_released_binary(
            &examples,
            released_binary,
            &install_page_path,
            &expected_version,
            expected_version_output.as_deref(),
        ) {
            record_failure(
                stats,
                &install_page_path,
                "released artifact startup on ubuntu:26.04 and GLIBC <= 2.43 without GLIBC_PRIVATE",
                &expected_version,
                &error,
            );
        }
    }

    let tutorial_pages = tutorial_pages(&docs, &docs.join(TUTORIAL_DIR))?;
    let mut examples_list = Vec::new();
    let mut literal_commands = Vec::new();
    let mut file_excerpts = Vec::new();
    let mut step_files = Vec::new();
    for page in &tutorial_pages {
        let content = match read(&docs.join(page)) {
            Ok(content) => content,
            Err(error) => {
                record_failure(
                    stats,
                    &docs.join(page),
                    "read tutorial page",
                    "readable page",
                    &error,
                );
                continue;
            }
        };
        let (page_examples, example_issues) = page_examples(page, &content);
        for issue in example_issues {
            record_parse_issue(stats, &docs, issue);
        }
        let literal_system = page_examples
            .first()
            .map(|example| example.system.as_str())
            .unwrap_or("");
        let (page_literals, skips, page_excerpts, literal_issues) =
            page_literal_commands(page, literal_system, &content);
        for skip in skips {
            stats.skips += 1;
            println!(
                "SKIP {}:{} {}",
                docs.join(&skip.page).display(),
                skip.line,
                skip.reason
            );
        }
        for issue in literal_issues {
            record_parse_issue(stats, &docs, issue);
        }
        for issue in unparsed_fences(page, &content) {
            record_parse_issue(stats, &docs, issue);
        }
        for (line, path) in page_step_files(&content) {
            step_files.push((page.clone(), line, path));
        }
        literal_commands.extend(page_literals);
        file_excerpts.extend(page_excerpts);
        examples_list.extend(page_examples);
    }
    for (page, line, path) in step_files {
        stats.checked += 1;
        let file = examples.join(&path);
        if fs::read_to_string(&file).is_ok_and(|text| !text.trim().is_empty()) {
            println!(
                "PASS {}:{} | steps file {} exists in the examples repository",
                docs.join(&page).display(),
                line,
                path
            );
        } else {
            record_failure(
                stats,
                &docs.join(&page),
                &format!("steps file fence at line {line}"),
                "a non-empty file in the examples repository",
                &format!("{} is missing or empty", file.display()),
            );
        }
    }
    for excerpt in file_excerpts {
        stats.checked += 1;
        match excerpt_matches(&examples, &excerpt.system, &excerpt.text) {
            Ok(true) => println!(
                "PASS {}:{} | file excerpt appears in examples/{}/**",
                docs.join(&excerpt.page).display(),
                excerpt.line,
                excerpt.system
            ),
            Ok(false) => record_failure(
                stats,
                &docs.join(&excerpt.page),
                &format!("text fence at line {}", excerpt.line),
                "excerpt lines occur contiguously in an examples file",
                "no matching file excerpt",
            ),
            Err(error) => record_failure(
                stats,
                &docs.join(&excerpt.page),
                &format!("text fence at line {}", excerpt.line),
                "searchable examples directory",
                &error,
            ),
        }
    }
    if examples_list.is_empty() && literal_commands.is_empty() {
        record_failure(
            stats,
            &docs.join(TUTORIAL_DIR),
            "tutorial coverage",
            "at least one command",
            "zero commands parsed",
        );
    }

    let mut cases_by_system = HashMap::new();
    for example in &examples_list {
        if let Entry::Vacant(entry) = cases_by_system.entry(example.system.clone()) {
            let manifest_path = examples
                .join("examples")
                .join(&example.system)
                .join("example.toml");
            match read(&manifest_path) {
                Ok(manifest) => {
                    entry.insert(manifest_cases(&manifest));
                }
                Err(error) => record_failure(
                    stats,
                    &example.page,
                    &format!("load {}", manifest_path.display()),
                    "readable manifest",
                    &error,
                ),
            }
        }
    }

    if selected_steps.is_empty() {
        record_failure(
            stats,
            &install_page_path,
            "install steps",
            "at least one selected step",
            "none selected",
        );
    }
    let install_script = match install_script {
        Ok(script) => Some(script),
        Err(error) => {
            record_failure(
                stats,
                &install_page_path,
                "assemble install route",
                "all referenced steps exist",
                &error,
            );
            None
        }
    };
    let container = start_container(&examples, candidate.as_deref(), &base_image)?;
    if let Some(script) = install_script {
        stats.checked += 1;
        match exec(&container, "bash", &["-e", "-c", &script]) {
            Ok(output) if output.status.success() => {
                println!("PASS {} | install route", install_page_path.display())
            }
            Ok(output) => {
                let text = output_text(&output);
                let step = failed_step(&text).unwrap_or_else(|| "install".to_owned());
                record_failure(
                    stats,
                    &install_page_path,
                    &step,
                    "install step exits 0",
                    &format!("exit {}: {}", status_code(&output), one_line(&text)),
                );
            }
            Err(error) => record_failure(
                stats,
                &install_page_path,
                "install route",
                "completed within timeout",
                &error,
            ),
        }
    }
    if let Some(candidate) = candidate.as_deref() {
        for (command, args) in [
            ("mkdir", vec!["-p", "/root/.local/bin"]),
            (
                "install",
                vec!["-m", "755", "/candidate-fsl", "/root/.local/bin/fsl"],
            ),
        ] {
            stats.checked += 1;
            match exec(&container, command, &args) {
                Ok(output) if output.status.success() => {}
                Ok(output) => record_failure(
                    stats,
                    &install_page_path,
                    &format!("install candidate {}", candidate.display()),
                    "exit 0",
                    &format!(
                        "exit {}: {}",
                        status_code(&output),
                        one_line(&output_text(&output))
                    ),
                ),
                Err(error) => record_failure(
                    stats,
                    &install_page_path,
                    "install candidate",
                    "completed within timeout",
                    &error,
                ),
            }
        }
    }

    stats.checked += 1;
    match exec(
        &container,
        "bash",
        &["-lc", "export PATH=/root/.local/bin:$PATH && fsl --version"],
    ) {
        Ok(version) => {
            let output = stdout_text(&version);
            let matches = matches_version_output(
                &output,
                &expected_version,
                expected_version_output.as_deref(),
            );
            if version.status.success() && matches {
                println!(
                    "PASS {} | fsl --version | {expected_version}",
                    install_page_path.display()
                );
            } else {
                record_failure(
                    stats,
                    &install_page_path,
                    "fsl --version",
                    &expected_version_output
                        .as_ref()
                        .map_or_else(|| expected_version.clone(), |lines| lines.join(" ")),
                    &format!(
                        "exit {}: {}{}",
                        status_code(&version),
                        one_line(&output),
                        stderr_suffix(&version)
                    ),
                );
            }
        }
        Err(error) => record_failure(
            stats,
            &install_page_path,
            "fsl --version",
            &expected_version,
            &error,
        ),
    }

    match disconnect_network(&container) {
        Ok(()) => println!("PASS gate | tutorial network disabled"),
        Err(error) => record_failure(
            stats,
            Path::new("gate"),
            "disable tutorial network",
            "network disconnected",
            &error,
        ),
    }

    for literal in literal_commands {
        stats.checked += 1;
        stats.tutorial_commands += 1;
        let expected_status = format!("exit {}", literal.expected_exit);
        let command_label = format!("line {}: {}", literal.line, literal.command);
        let shell_command = literal_shell_command(&literal);
        match exec(&container, "bash", &["-lc", &shell_command]) {
            Ok(actual) => {
                let actual_text = normalize_lines(&stdout_text(&actual));
                let expected_text = normalize_lines(&literal.expected);
                let version_command = literal.command.trim() == "fsl --version";
                let matches_output = if version_command {
                    let expected_lines: Vec<String> = expected_text
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .map(|line| line.trim().to_owned())
                        .collect();
                    matches_version_output(
                        &stdout_text(&actual),
                        expected_lines.first().map_or("", String::as_str),
                        Some(&expected_lines),
                    ) && actual.stderr.is_empty()
                } else {
                    actual_text == expected_text
                };
                let expected_exit = if version_command {
                    0
                } else {
                    literal.expected_exit
                };
                if expected_exit == status_code(&actual) && matches_output {
                    println!(
                        "PASS {} | {}",
                        docs.join(&literal.page).display(),
                        literal.command
                    );
                } else {
                    record_failure(
                        stats,
                        &docs.join(&literal.page),
                        &command_label,
                        &format!("{} and {}", expected_status, one_line(&expected_text)),
                        &format!(
                            "exit {} and {}{}",
                            status_code(&actual),
                            one_line(&actual_text),
                            stderr_suffix(&actual)
                        ),
                    );
                }
            }
            Err(error) => record_failure(
                stats,
                &docs.join(&literal.page),
                &command_label,
                &expected_status,
                &error,
            ),
        }
    }
    for example in examples_list {
        stats.checked += 1;
        if example.kind != ExampleKind::Source {
            stats.tutorial_commands += 1;
        }
        let Some(case) = cases_by_system
            .get(&example.system)
            .and_then(|cases| cases.get(&example.id))
        else {
            record_failure(
                stats,
                &docs.join(&example.page),
                &format!("example {}/{}", example.system, example.id),
                "matching example.toml case",
                "case missing or manifest unreadable",
            );
            continue;
        };
        if case.status != "running" {
            record_failure(
                stats,
                &docs.join(&example.page),
                &format!("example {}/{}", example.system, example.id),
                "running case shown by docs renderer",
                &format!("manifest status is {:?}", case.status),
            );
            continue;
        }
        if let Err(error) = validate_example_parts(&examples, &example, case) {
            record_failure(
                stats,
                &docs.join(&example.page),
                &format!("render example {}/{}", example.system, example.id),
                "all shown source/data/request parts resolve",
                &error,
            );
        }
        if example.kind == ExampleKind::Source {
            let source_path = examples
                .join("examples")
                .join(&example.system)
                .join(&case.file);
            match read(&source_path) {
                Ok(source) if !source.is_empty() => println!(
                    "PASS {}:{} | source {}",
                    docs.join(&example.page).display(),
                    example.line,
                    source_path.display()
                ),
                Ok(_) => record_failure(
                    stats,
                    &docs.join(&example.page),
                    &format!("source {}/{}", example.system, example.id),
                    "non-empty displayed source",
                    "source file is empty",
                ),
                Err(error) => record_failure(
                    stats,
                    &docs.join(&example.page),
                    &format!("source {}/{}", example.system, example.id),
                    "readable source file",
                    &error,
                ),
            }
            continue;
        }
        let expected_path = examples
            .join("examples")
            .join(&example.system)
            .join("expected")
            .join(format!("{}.json", example.id));
        let expected: Value = match read(&expected_path).and_then(|text| {
            serde_json::from_str(&text)
                .map_err(|error| format!("{}: {error}", expected_path.display()))
        }) {
            Ok(expected) => expected,
            Err(error) => {
                record_failure(
                    stats,
                    &docs.join(&example.page),
                    &format!("expected output {}", example.id),
                    "valid expected JSON",
                    &error,
                );
                continue;
            }
        };
        let expected_output = match render_output(&expected, case.expected_exit, &example.view) {
            Ok(output) => output,
            Err(error) => {
                record_failure(
                    stats,
                    &docs.join(&example.page),
                    &format!("fsl {}", case.command),
                    "renderable page output",
                    &error,
                );
                continue;
            }
        };
        // The docs remark renderer displays `fsl <case.command> --format json`.
        let displayed_command = format!("fsl {} --format json", case.command);
        let shell_command = format!(
            "cd /candidate-examples/examples/{} && export PATH=/root/.local/bin:$PATH && {}",
            example.system, displayed_command
        );
        let executed_command = shell_command
            .rsplit_once(" && ")
            .map(|(_, command)| command);
        if executed_command != Some(displayed_command.as_str()) {
            record_failure(
                stats,
                &docs.join(&example.page),
                &displayed_command,
                "displayed command equals executed command",
                &shell_command,
            );
            continue;
        }
        match exec(&container, "bash", &["-lc", &shell_command]) {
            Ok(actual) => {
                let actual_output = stdout_text(&actual);
                let actual_json = serde_json::from_str::<Value>(&actual_output)
                    .ok()
                    .map(|value| project_recorded_outcome(&value));
                let actual_render = actual_json
                    .as_ref()
                    .map(|value| render_output(value, status_code(&actual), &example.view));
                if status_code(&actual) == case.expected_exit
                    && actual_render
                        .as_ref()
                        .and_then(|rendered| rendered.as_ref().ok())
                        == Some(&expected_output)
                {
                    println!(
                        "PASS {}:{} | {}",
                        docs.join(&example.page).display(),
                        example.line,
                        displayed_command
                    );
                } else {
                    let got = actual_render.map_or_else(
                        || {
                            format!(
                                "exit {} and invalid JSON: {}{}",
                                status_code(&actual),
                                one_line(&actual_output),
                                stderr_suffix(&actual)
                            )
                        },
                        |rendered| {
                            rendered.map_or_else(
                                |error| {
                                    format!(
                                        "exit {} and invalid output: {}{}",
                                        status_code(&actual),
                                        error,
                                        stderr_suffix(&actual)
                                    )
                                },
                                |value| {
                                    format!(
                                        "exit {} and {}{}",
                                        status_code(&actual),
                                        one_line(&value),
                                        stderr_suffix(&actual)
                                    )
                                },
                            )
                        },
                    );
                    record_failure(
                        stats,
                        &docs.join(&example.page),
                        &displayed_command,
                        &format!(
                            "exit {} and {}",
                            case.expected_exit,
                            one_line(&expected_output)
                        ),
                        &got,
                    );
                }
            }
            Err(error) => record_failure(
                stats,
                &docs.join(&example.page),
                &displayed_command,
                &format!("exit {}", case.expected_exit),
                &error,
            ),
        }
    }
    Ok(())
}

#[implements(
    "FR-030-AC-1",
    "FR-030-AC-2",
    "FR-030-AC-3",
    "FR-030-AC-4",
    "FR-030-AC-5"
)]
fn run_host_archive_journey(
    stats: &mut GateStats,
    docs: &Path,
    examples: &Path,
    archive: &Path,
    expected_revision: &str,
) -> Result<(), String> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err("--released-archive requires macOS on Apple silicon".to_owned());
    }
    let docs_commit = git_commit(docs)?;
    let examples_commit = git_commit(examples)?;
    if docs_commit != RELEASED_ARCHIVE_DOCS_COMMIT
        || examples_commit != RELEASED_ARCHIVE_EXAMPLES_COMMIT
    {
        return Err(format!(
            "--released-archive requires docs {RELEASED_ARCHIVE_DOCS_COMMIT} and examples {RELEASED_ARCHIVE_EXAMPLES_COMMIT}; got docs {docs_commit} and examples {examples_commit}"
        ));
    }
    println!("docs commit: {docs_commit}");
    println!("examples commit: {examples_commit}");
    println!("candidate archive: {}", archive.display());

    let install_page = docs.join(INSTALL_PAGE);
    let install_steps = examples.join(INSTALL_STEPS);
    let tutorial_steps = examples.join("tutorials/write-a-model/steps.md");
    for required in [&install_page, &install_steps, &tutorial_steps] {
        if !required.is_file() {
            return Err(format!(
                "pinned journey input is missing: {}",
                required.display()
            ));
        }
    }
    verify_archive_has_install_programs(archive)?;

    let home = TemporaryDirectory::create("qsl3278-macos-journey")?;
    let install = Command::new("node")
        .args([
            "tools/steps.mjs",
            "run",
            "install-test/steps.md",
            "--host",
            "--skip",
            HOST_INSTALL_SKIPS,
        ])
        .current_dir(examples)
        .env("HOME", home.path())
        .env("archive", archive)
        .output()
        .map_err(|error| format!("run documented host install test: {error}"))?;
    print_command_output("documented host install test", &install);
    stats.checked += 1;
    if !install.status.success() {
        return Err(format!(
            "documented host install test exited {}",
            status_code(&install)
        ));
    }

    let bin = home.path().join(".local/bin");
    let fsl = bin.join("fsl");
    let plugin_launcher = bin.join("fsl-plugin-launch");
    for installed in [&fsl, &plugin_launcher] {
        if !installed.is_file() {
            return Err(format!(
                "documented install did not install {}",
                installed.display()
            ));
        }
        #[cfg(unix)]
        if fs::metadata(installed)
            .map_err(|error| format!("{}: {error}", installed.display()))?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            return Err(format!("{} is not executable", installed.display()));
        }
    }

    let version = Command::new(&fsl)
        .arg("--version")
        .output()
        .map_err(|error| format!("run installed fsl --version: {error}"))?;
    let actual_version = stdout_text(&version);
    let expected_version = [
        RELEASED_ARCHIVE_VERSION.to_owned(),
        format!("FSL revision: {expected_revision}"),
    ];
    stats.checked += 1;
    if !version.status.success()
        || !version.stderr.is_empty()
        || !matches_version_output(
            &actual_version,
            RELEASED_ARCHIVE_VERSION,
            Some(&expected_version),
        )
    {
        return Err(format!(
            "installed fsl --version expected exact stdout {:?}, empty stderr and exit 0; got exit {}, stdout {:?}, stderr {:?}",
            expected_version,
            status_code(&version),
            actual_version,
            stderr_text(&version)
        ));
    }
    println!(
        "PASS installed fsl --version | {} / {}",
        expected_version[0], expected_version[1]
    );

    let tutorial = Command::new("make")
        .arg("tutorial-write-model-test")
        .current_dir(examples)
        .env("HOME", home.path())
        .env("FSL", &fsl)
        .output()
        .map_err(|error| format!("run pinned write-a-model tutorial: {error}"))?;
    print_command_output("pinned write-a-model tutorial", &tutorial);
    if !record_tutorial_attempt(stats, tutorial.status.success()) {
        return Err(format!(
            "pinned write-a-model tutorial exited {}",
            status_code(&tutorial)
        ));
    }
    println!("PASS pinned write-a-model generator, compile and refusal assertions");
    Ok(())
}

#[implements("FR-030-AC-3", "FR-030-AC-4")]
fn record_tutorial_attempt(stats: &mut GateStats, succeeded: bool) -> bool {
    stats.checked += 1;
    stats.tutorial_commands += 1;
    succeeded
}

#[implements("FR-030-AC-1", "FR-030-AC-5")]
fn verify_archive_has_install_programs(archive: &Path) -> Result<(), String> {
    let listing = Command::new("tar")
        .args(["-tzf"])
        .arg(archive)
        .output()
        .map_err(|error| format!("list candidate archive {}: {error}", archive.display()))?;
    if !listing.status.success() {
        return Err(format!(
            "candidate archive {} is not a readable gzip tar archive: {}",
            archive.display(),
            one_line(&output_text(&listing))
        ));
    }
    let names = stdout_text(&listing);
    let missing = missing_install_programs(&names);
    if !missing.is_empty() {
        return Err(format!(
            "candidate archive {} does not contain {}",
            archive.display(),
            missing.join(" and ")
        ));
    }
    Ok(())
}

#[implements("FR-030-AC-1", "FR-030-AC-5")]
fn missing_install_programs(listing: &str) -> Vec<&'static str> {
    ["fsl", "fsl-plugin-launch"]
        .into_iter()
        .filter(|program| {
            !listing
                .lines()
                .any(|name| name.trim_end_matches('/') == *program)
        })
        .collect()
}

struct TemporaryDirectory(PathBuf);

impl TemporaryDirectory {
    fn create(prefix: &str) -> Result<Self, String> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| format!("system clock: {error}"))?
            .as_nanos();
        let path = env::temp_dir().join(format!("{prefix}-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).map_err(|error| format!("create {}: {error}", path.display()))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn print_command_output(label: &str, output: &Output) {
    let stdout = stdout_text(output);
    if !stdout.trim().is_empty() {
        println!("{label} stdout:\n{}", stdout.trim_end());
    }
    let stderr = stderr_text(output);
    if !stderr.trim().is_empty() {
        println!("{label} stderr:\n{}", stderr.trim_end());
    }
}

fn git_commit(repository: &Path) -> Result<String, String> {
    let path = repository.display().to_string();
    let output = Command::new("git")
        .args(["-C", &path, "rev-parse", "HEAD"])
        .output()
        .map_err(|error| format!("git rev-parse {}: {error}", repository.display()))?;
    if !output.status.success() {
        return Err(format!(
            "git rev-parse {} failed: {}",
            repository.display(),
            one_line(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn record_failure(stats: &mut GateStats, page: &Path, command: &str, expected: &str, got: &str) {
    stats.failures += 1;
    fail_line(page, command, expected, got);
}

fn record_parse_issue(stats: &mut GateStats, docs: &Path, issue: ParseIssue) {
    stats.checked += 1;
    stats.skips += 1;
    println!(
        "SKIP {}:{} {}",
        docs.join(&issue.page).display(),
        issue.line,
        issue.reason
    );
    record_failure(
        stats,
        &docs.join(issue.page),
        &format!("fence at line {}", issue.line),
        "checked or explicitly allowlisted fence",
        &issue.reason,
    );
}

type GateArguments = (
    PathBuf,
    PathBuf,
    Option<PathBuf>,
    Option<PathBuf>,
    Option<PathBuf>,
    Option<String>,
    String,
);

#[implements("FR-030-AC-1", "FR-030-AC-5")]
fn arguments() -> Result<GateArguments, String> {
    let mut args = env::args().skip(1);
    let mut docs = None;
    let mut examples = None;
    let mut candidate = None;
    let mut released_binary = None;
    let mut released_archive = None;
    let mut expected_revision = None;
    let mut base_image = None;
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value after {arg}"))?;
        match arg.as_str() {
            "--docs" => docs = Some(PathBuf::from(value)),
            "--examples" => examples = Some(PathBuf::from(value)),
            "--fsl-binary" => candidate = Some(PathBuf::from(value)),
            "--released-binary" => released_binary = Some(PathBuf::from(value)),
            "--released-archive" => released_archive = Some(PathBuf::from(value)),
            "--expected-fsl-revision" => expected_revision = Some(value),
            "--base-image" => base_image = Some(value),
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    let docs = docs.ok_or_else(|| {
        "usage: alpha-journey-gate --docs PATH --examples PATH [--fsl-binary PATH] [--released-binary PATH] [--released-archive PATH --expected-fsl-revision REVISION] [--base-image IMAGE]".to_owned()
    })?;
    let examples = examples.ok_or_else(|| {
        "usage: alpha-journey-gate --docs PATH --examples PATH [--fsl-binary PATH] [--released-binary PATH] [--released-archive PATH --expected-fsl-revision REVISION] [--base-image IMAGE]".to_owned()
    })?;
    if !docs.is_dir() || !examples.is_dir() {
        return Err("--docs and --examples must name existing checkouts".to_owned());
    }
    let docs = docs
        .canonicalize()
        .map_err(|error| format!("{}: {error}", docs.display()))?;
    let examples = examples
        .canonicalize()
        .map_err(|error| format!("{}: {error}", examples.display()))?;
    let candidate = candidate
        .map(|path| {
            if !path.is_file() {
                return Err(format!("{} is not a file", path.display()));
            }
            if !is_linux_elf(&path) {
                return Err(format!(
                    "{} is not a Linux ELF binary; --fsl-binary requires Linux ELF",
                    path.display()
                ));
            }
            path.canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .transpose()?;
    let released_binary = released_binary
        .map(|path| {
            if !path.is_file() {
                return Err(format!("{} is not a file", path.display()));
            }
            if !is_linux_elf(&path) {
                return Err(format!(
                    "{} is not a Linux ELF binary; --released-binary requires Linux ELF",
                    path.display()
                ));
            }
            path.canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .transpose()?;
    let released_archive = released_archive
        .map(|path| {
            if !path.is_file() {
                return Err(format!("{} is not a file", path.display()));
            }
            path.canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .transpose()?;
    if released_archive.is_some() != expected_revision.is_some() {
        return Err(
            "--released-archive and --expected-fsl-revision must be supplied together".to_owned(),
        );
    }
    if expected_revision
        .as_deref()
        .is_some_and(|revision| !is_full_revision(revision))
    {
        return Err("--expected-fsl-revision must be exactly 40 hexadecimal characters".to_owned());
    }
    if released_archive.is_some() && (candidate.is_some() || released_binary.is_some()) {
        return Err(
            "--released-archive cannot be combined with --fsl-binary or --released-binary"
                .to_owned(),
        );
    }
    if released_archive.is_some() && base_image.is_some() {
        return Err("--released-archive cannot be combined with --base-image".to_owned());
    }
    if expected_revision.is_some() && (candidate.is_some() || released_binary.is_some()) {
        return Err("--expected-fsl-revision can only be used with --released-archive".to_owned());
    }
    let base_image = base_image.unwrap_or_else(|| "ubuntu:26.04".to_owned());
    Ok((
        docs,
        examples,
        candidate,
        released_binary,
        released_archive,
        expected_revision,
        base_image,
    ))
}

#[implements("FR-030-AC-2")]
fn is_full_revision(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_linux_elf(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0; 4];
    file.read_exact(&mut magic).is_ok() && magic == *b"\x7fELF"
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn install_step_ids(page: &str, candidate: bool) -> Vec<String> {
    let mut ids = Vec::new();
    let mut section = String::new();
    for line in page.lines() {
        if let Some(heading) = line.trim().strip_prefix("## ") {
            section = heading.to_owned();
        }
        let Some(reference) = line.trim().strip_prefix("```steps ") else {
            continue;
        };
        for id in reference.split_whitespace() {
            let selected = if candidate {
                id == "prerequisites" || (section == "Run the examples" && id == "clone")
            } else {
                section != "Build the driver from source"
            };
            if selected && !ids.iter().any(|existing| existing == id) {
                ids.push(id.to_owned());
            }
        }
    }
    ids
}

fn step_blocks(source: &str) -> HashMap<String, String> {
    let mut blocks = HashMap::new();
    let mut current_id = None;
    let mut contents = Vec::new();
    for line in source.lines() {
        if let Some(id) = line.trim().strip_prefix("```bash step=") {
            current_id = Some(id.trim().to_owned());
            contents.clear();
        } else if line.trim() == "```" {
            if let Some(id) = current_id.take() {
                blocks.insert(id, contents.join("\n"));
            }
        } else if current_id.is_some() {
            contents.push(line.to_owned());
        }
    }
    blocks
}

fn assemble_install_script(
    ids: &[String],
    blocks: &HashMap<String, String>,
    page: &Path,
) -> Result<String, String> {
    let mut script = String::from("set -eE\n");
    script.push_str(
        r#"trap 'status=$?; printf "__STEP_FAILED__%s\n" "$step_id"; exit "$status"' ERR"#,
    );
    script.push('\n');
    for id in ids {
        let block = blocks
            .get(id)
            .ok_or_else(|| format!("{} references missing install step {id}", page.display()))?;
        script.push_str(&format!("step_id={id}\nprintf '__STEP_START__{id}\\n'\n"));
        script.push_str(block);
        script.push('\n');
        script.push_str(&format!("printf '__STEP_OK__{id}\\n'\n"));
    }
    Ok(script)
}

fn expected_version(page: &str) -> Option<String> {
    for line in page.lines() {
        let line = line.trim();
        if let Some(version) = line.strip_prefix("FSL v") {
            if let Some(version) = version.split_whitespace().next() {
                return Some(version.trim_end_matches('.').to_owned());
            }
        }
        if let Some(version) = line.strip_prefix("The latest published driver release is v") {
            if let Some(version) = version.split_whitespace().next() {
                return Some(version.trim_end_matches('.').to_owned());
            }
        }
        if let Some((_, version_statement)) = line.split_once("Version ") {
            if let Some(version) = version_statement.split_whitespace().next() {
                let version = version.trim_end_matches('.');
                let is_numeric_version = version.contains('.')
                    && version
                        .split('.')
                        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
                if is_numeric_version {
                    return Some(version.to_owned());
                }
            }
        }
    }
    None
}

fn expected_version_output(page: &str) -> Option<Vec<String>> {
    let mut lines = page.lines();
    while let Some(line) = lines.next() {
        if !matches!(line.trim(), "$ fsl --version" | "fsl --version") {
            continue;
        }
        let mut output = Vec::new();
        for line in lines.by_ref() {
            if line.trim() == "```" {
                break;
            }
            if !line.trim().is_empty() {
                output.push(line.trim().to_owned());
            }
        }
        return (!output.is_empty()).then_some(output);
    }
    None
}

fn tutorial_pages(docs: &Path, directory: &Path) -> Result<Vec<PathBuf>, String> {
    let mut pages = Vec::new();
    for entry in
        fs::read_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?
    {
        let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if entry
            .file_type()
            .map_err(|error| format!("{}: {error}", entry.path().display()))?
            .is_file()
            && file_name.starts_with("tutorial-")
            && file_name.ends_with(".md")
        {
            pages.push(Path::new(TUTORIAL_DIR).join(file_name.as_ref()));
        }
    }
    pages.push(Path::new(REFINEMENT_PAGE).to_path_buf());
    pages.push(Path::new(WRITE_A_MODEL_PAGE).to_path_buf());
    let protocols = docs.join("src/content/docs/fsl/learn/protocols.md");
    if protocols.is_file() {
        pages.push(Path::new("src/content/docs/fsl/learn/protocols.md").to_path_buf());
    }
    pages.sort();
    if pages.is_empty() {
        return Err(format!(
            "{} has no tutorial-*.md pages",
            directory.display()
        ));
    }
    Ok(pages)
}

fn fence_open(line: &str) -> Option<(char, usize, usize, &str)> {
    let indent = line.len() - line.trim_start().len();
    let content = &line[indent..];
    let marker = content.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let length = content
        .chars()
        .take_while(|character| *character == marker)
        .count();
    (length >= 3).then_some((marker, length, indent, &content[length..]))
}

fn fence_close(line: &str, marker: char, minimum_length: usize) -> bool {
    let content = line.trim();
    let length = content
        .chars()
        .take_while(|character| *character == marker)
        .count();
    length >= minimum_length && content[length..].trim().is_empty()
}

fn page_examples(page: &Path, source: &str) -> (Vec<Example>, Vec<ParseIssue>) {
    let mut examples = Vec::new();
    let mut issues = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let Some((_, _, _, info)) = fence_open(line) else {
            continue;
        };
        let number = index + 1;
        let info = info.trim();
        let Some(reference) = info.strip_prefix("example") else {
            continue;
        };
        let Some(separator) = reference
            .chars()
            .next()
            .filter(|character| character.is_whitespace())
        else {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: "example fence is missing its reference".to_owned(),
            });
            continue;
        };
        let reference = &reference[separator.len_utf8()..];
        let Some(key) = reference.split_whitespace().next() else {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: "example fence is missing its reference".to_owned(),
            });
            continue;
        };
        let Some((system, id)) = key.split_once('/') else {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: format!("example reference {key:?} must be system/id"),
            });
            continue;
        };
        let show = attribute(reference, "show").unwrap_or("source data command");
        let show = show
            .split(|character: char| character.is_whitespace() || character == ',')
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if show.iter().any(|part| {
            !matches!(
                part.as_str(),
                "source" | "file" | "data" | "request" | "command" | "output"
            )
        }) {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: format!("unsupported example part in show={show:?}"),
            });
            continue;
        }
        let kind = if show.iter().any(|part| part == "command") {
            ExampleKind::Command
        } else if show.iter().any(|part| part == "output") {
            ExampleKind::Output
        } else if show
            .iter()
            .any(|part| part == "source" || part == "file" || part == "data" || part == "request")
        {
            ExampleKind::Source
        } else {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: "example block does not show a checked command, output, or file part"
                    .to_owned(),
            });
            continue;
        };
        let fields = attribute(reference, "fields");
        if fields == Some("") {
            issues.push(ParseIssue {
                page: page.to_path_buf(),
                line: number,
                reason: "fields= must name at least one output field".to_owned(),
            });
            continue;
        }
        let view = if reference.split_whitespace().any(|part| part == "summary") {
            OutputView::Summary
        } else if let Some(fields) = fields {
            let fields = fields
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if fields.is_empty() {
                issues.push(ParseIssue {
                    page: page.to_path_buf(),
                    line: number,
                    reason: "fields= must name at least one output field".to_owned(),
                });
                continue;
            }
            OutputView::Fields(fields)
        } else {
            OutputView::Summary
        };
        examples.push(Example {
            page: page.to_path_buf(),
            line: number,
            id: id.to_owned(),
            system: system.to_owned(),
            kind,
            show,
            view,
        });
    }
    (examples, issues)
}

fn attribute<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=\"");
    let (_, value) = source.split_once(&prefix)?;
    value.split_once('"').map(|(value, _)| value)
}

fn page_literal_commands(
    page: &Path,
    system: &str,
    source: &str,
) -> (
    Vec<LiteralCommand>,
    Vec<AllowedSkip>,
    Vec<FileExcerpt>,
    Vec<ParseIssue>,
) {
    let mut commands = Vec::new();
    let mut skips = Vec::new();
    let mut excerpts = Vec::new();
    let mut issues = Vec::new();
    let mut in_text_block: Option<(char, usize)> = None;
    let mut lines: Vec<String> = Vec::new();
    let mut block_line = 0;
    let mut fence_indent = 0;
    let mut declared_exit: Option<i32> = None;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if in_text_block.is_none()
            && fence_open(line).is_some_and(|(_, _, _, info)| {
                let info = info.trim();
                info == "text" || info.starts_with("text ")
            })
        {
            let (marker, length, _, _) = fence_open(line).expect("checked fence");
            in_text_block = Some((marker, length));
            lines.clear();
            block_line = index + 1;
            fence_indent = line.len() - line.trim_start().len();
            declared_exit = trimmed
                .split_whitespace()
                .find_map(|part| part.strip_prefix("exit="))
                .and_then(|value| value.parse().ok());
        } else if in_text_block.is_some_and(|(marker, length)| fence_close(line, marker, length)) {
            let content = lines.iter().map(|line| line.trim_end()).collect::<Vec<_>>();
            let first = content
                .iter()
                .position(|line| !line.trim().is_empty())
                .map(|index| content[index].trim());
            if let Some(command) = first.filter(|line| {
                ["fsl ", "cat ", "sed ", MODEL_GENERATOR_PREFIX]
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
            }) {
                let expected = lines
                    .iter()
                    .skip(
                        content
                            .iter()
                            .position(|line| !line.trim().is_empty())
                            .unwrap_or(0)
                            + 1,
                    )
                    .map(|line| line.trim_end())
                    .collect::<Vec<_>>()
                    .join("\n");
                if declared_exit.is_some_and(|exit| exit != 0) {
                    issues.push(ParseIssue {
                        page: page.to_path_buf(),
                        line: block_line,
                        reason: format!("literal command {command:?} shows non-zero exit {}; use an example block backed by a case", declared_exit.unwrap_or_default()),
                    });
                }
                if let Some(exit) = shown_nonzero_exit(&expected) {
                    issues.push(ParseIssue {
                        page: page.to_path_buf(),
                        line: block_line,
                        reason: format!("literal command {command:?} shows exit {exit}; use an example block backed by a case"),
                    });
                }
                commands.push(LiteralCommand {
                    page: page.to_path_buf(),
                    system: system.to_owned(),
                    command: command.to_owned(),
                    expected,
                    expected_exit: 0,
                    line: block_line,
                });
            } else if let Some(command) =
                first.filter(|line| line.starts_with("git clone ") || line.starts_with("cd "))
            {
                skips.push(AllowedSkip {
                    page: page.to_path_buf(),
                    line: block_line,
                    reason: format!("allowlisted tutorial setup command: {command}"),
                });
            } else if !lines.iter().all(|line| line.trim().is_empty()) {
                excerpts.push(FileExcerpt {
                    page: page.to_path_buf(),
                    line: block_line,
                    system: system.to_owned(),
                    text: lines.join("\n"),
                });
            } else {
                issues.push(ParseIssue {
                    page: page.to_path_buf(),
                    line: block_line,
                    reason: "empty text fence".to_owned(),
                });
            }
            in_text_block = None;
        } else if in_text_block.is_some() {
            let dedented = line
                .get(fence_indent..)
                .filter(|_| line.len() >= fence_indent)
                .unwrap_or(line);
            lines.push(dedented.to_owned());
        }
    }
    if in_text_block.is_some() {
        issues.push(ParseIssue {
            page: page.to_path_buf(),
            line: block_line,
            reason: "unterminated text fence".to_owned(),
        });
    }
    (commands, skips, excerpts, issues)
}

/// The shell command that runs one literal tutorial command in the container.
///
/// A command runs in its system folder. The model generator is the one command that
/// writes a file, and the examples mount is read-only: it runs from the examples root,
/// writes to a temporary file, and the generated model must equal the written file.
fn literal_shell_command(literal: &LiteralCommand) -> String {
    let words: Vec<&str> = literal.command.split_whitespace().collect();
    if literal.command.starts_with(MODEL_GENERATOR_PREFIX) && words.len() == 4 {
        return format!(
            "cd /candidate-examples && export PATH=/root/.local/bin:$PATH && node tools/model.mjs {} /tmp/journey-model.json && cmp /tmp/journey-model.json {}",
            words[2], words[3]
        );
    }
    format!(
        "cd /candidate-examples/examples/{} && export PATH=/root/.local/bin:$PATH && {}",
        literal.system, literal.command
    )
}

fn shown_nonzero_exit(text: &str) -> Option<i32> {
    text.match_indices("exit ").find_map(|(index, _)| {
        text[index + 5..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<i32>()
            .ok()
            .filter(|exit| *exit != 0)
    })
}

/// The files that a `steps file=<path>` fence renders, with the line of the fence.
fn page_step_files(source: &str) -> Vec<(usize, String)> {
    source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (_, _, _, info) = fence_open(line)?;
            let path = info.trim().strip_prefix("steps file=")?;
            Some((index + 1, path.trim().to_owned()))
        })
        .collect()
}

fn unparsed_fences(page: &Path, source: &str) -> Vec<ParseIssue> {
    let mut issues = Vec::new();
    let mut opening: Option<(usize, String, char, usize)> = None;
    for (index, line) in source.lines().enumerate() {
        if let Some((marker, length, _, info)) = fence_open(line) {
            if opening
                .as_ref()
                .is_some_and(|(_, _, open_marker, open_len)| {
                    fence_close(line, *open_marker, *open_len)
                })
            {
                opening = None;
                continue;
            }
            if opening.is_some() {
                issues.push(ParseIssue {
                    page: page.to_path_buf(),
                    line: index + 1,
                    reason: "nested fenced block before a closing fence".to_owned(),
                });
            }
            let kind = info.trim();
            opening = Some((index + 1, kind.to_owned(), marker, length));
            if !(kind == "example"
                || kind.starts_with("example ")
                || kind == "text"
                || kind.starts_with("text ")
                || kind.starts_with("steps file="))
            {
                issues.push(ParseIssue {
                    page: page.to_path_buf(),
                    line: index + 1,
                    reason: format!("unparsed fenced block {kind:?}"),
                });
            }
        }
    }
    if let Some((line, kind, _, _)) = opening {
        issues.push(ParseIssue {
            page: page.to_path_buf(),
            line,
            reason: format!("unterminated {kind:?} fence"),
        });
    }
    issues
}

fn manifest_cases(source: &str) -> HashMap<String, Case> {
    let mut cases = HashMap::new();
    for section in source.split("[[case]]").skip(1) {
        let id = quoted_field(section, "id");
        let rule = quoted_field(section, "rule");
        let command = quoted_field(section, "command");
        let file = quoted_field(section, "file");
        let status = quoted_field(section, "status");
        let expected_exit = integer_field(section, "expect_exit");
        if let (
            Some(id),
            Some(rule),
            Some(command),
            Some(file),
            Some(status),
            Some(expected_exit),
        ) = (id, rule, command, file, status, expected_exit)
        {
            cases.insert(
                id,
                Case {
                    rule,
                    command,
                    file,
                    status,
                    expected_exit,
                },
            );
        }
    }
    cases
}

fn quoted_field(section: &str, field: &str) -> Option<String> {
    section.lines().find_map(|line| {
        let value = line.trim().strip_prefix(&format!("{field} = \""))?;
        let mut chars = value.chars();
        let mut output = String::new();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(output),
                '\\' => match chars.next()? {
                    '"' => output.push('"'),
                    '\\' => output.push('\\'),
                    other => {
                        output.push('\\');
                        output.push(other);
                    }
                },
                other => output.push(other),
            }
        }
        None
    })
}

fn integer_field(section: &str, field: &str) -> Option<i32> {
    section.lines().find_map(|line| {
        line.trim()
            .strip_prefix(&format!("{field} = "))?
            .parse()
            .ok()
    })
}

fn trim_rule(source: &str, rule: &str) -> String {
    if rule.is_empty() {
        return source.trim_end().to_owned();
    }
    let lines = source.lines().collect::<Vec<_>>();
    let needle = rule;
    let Some(at) = lines
        .iter()
        .position(|line| !line.trim().starts_with("//") && line.contains(needle))
    else {
        return source.trim_end().to_owned();
    };
    let mut start = at;
    while start > 0 && lines[start - 1].trim().starts_with("//") {
        start -= 1;
    }
    let mut depth = 0_i32;
    let mut end = at;
    for (index, line) in lines.iter().enumerate().skip(at) {
        depth += line.matches('{').count() as i32;
        depth -= line.matches('}').count() as i32;
        end = index;
        if depth <= 0 && (line.contains('}') || line.contains(';')) {
            break;
        }
    }
    lines[start..=end].join("\n")
}

fn validate_example_parts(examples: &Path, example: &Example, case: &Case) -> Result<(), String> {
    let system_dir = examples.join("examples").join(&example.system);
    let source_path = system_dir.join(&case.file);
    if example
        .show
        .iter()
        .any(|part| part == "source" || part == "file")
    {
        let source = read(&source_path)?;
        let rendered = if example.show.iter().any(|part| part == "file") {
            source
        } else {
            trim_rule(&source, &case.rule)
        };
        if rendered.trim().is_empty() {
            return Err(format!("{} renders no source text", source_path.display()));
        }
    }
    if example
        .show
        .iter()
        .any(|part| part == "request" || part == "data")
    {
        let request = case
            .command
            .split_whitespace()
            .nth(1)
            .ok_or_else(|| format!("case {} has no request argument", example.id))?;
        let request_path = system_dir.join(request);
        let request_text = read(&request_path)?;
        if example.show.iter().any(|part| part == "data") {
            let request_json: Value = serde_json::from_str(&request_text)
                .map_err(|error| format!("{}: {error}", request_path.display()))?;
            if let Some(observations) = request_json
                .pointer("/request/clause/observations")
                .and_then(Value::as_object)
            {
                for relative in observations.values().filter_map(Value::as_str) {
                    let data_path = request_path.parent().unwrap_or(&system_dir).join(relative);
                    read(&data_path)?;
                }
            }
        }
    }
    Ok(())
}

fn render_output(value: &Value, exit: i32, view: &OutputView) -> Result<String, String> {
    match view {
        OutputView::Summary => {
            let items = value
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                let category = value
                    .get("category")
                    .ok_or_else(|| "summary has no category".to_owned())?;
                return Ok(format!("{}, exit {exit}", show_value(category)));
            }
            items
                .iter()
                .map(|item| {
                    let name = item
                        .get("clause")
                        .or_else(|| item.get("claim_name"))
                        .or_else(|| value.get("category"))
                        .ok_or_else(|| "summary item has no clause or category".to_owned())?;
                    let result = item
                        .get("result")
                        .or_else(|| item.get("record").and_then(|record| record.get("result")))
                        .ok_or_else(|| "summary item has no result".to_owned())?;
                    Ok(format!(
                        "{}: {}, exit {exit}",
                        show_value(name),
                        show_value(result)
                    ))
                })
                .collect::<Result<Vec<_>, String>>()
                .map(|lines| lines.join("\n"))
        }
        OutputView::Fields(fields) => {
            let items = value.get("items").and_then(Value::as_array);
            let diagnostics = value.get("diagnostics").and_then(Value::as_array);
            let records = items
                .filter(|records| !records.is_empty())
                .or_else(|| diagnostics.filter(|records| !records.is_empty()))
                .map(|records| records.iter().collect::<Vec<_>>())
                .unwrap_or_else(|| vec![value]);
            records
                .iter()
                .enumerate()
                .map(|(index, record)| {
                    let mut lines = Vec::new();
                    for field in fields {
                        let path = field.split('.').collect::<Vec<_>>();
                        let values = path_values(record, &path);
                        let values = if values.is_empty() {
                            path_values(value, &path)
                        } else {
                            values
                        };
                        if values.is_empty() {
                            return Err(format!(
                                "field {field} is absent from record {}",
                                index + 1
                            ));
                        }
                        for selected in values {
                            lines.push(format!("{field}: {}", show_value(selected)));
                        }
                    }
                    Ok(lines.join("\n"))
                })
                .collect::<Result<Vec<_>, String>>()
                .map(|records| records.join("\n\n"))
        }
    }
}

fn project_recorded_outcome(raw: &Value) -> Value {
    if raw.get("format").and_then(Value::as_str) != Some("filament-outcome/1") {
        return serde_json::json!({ "outcome": null });
    }
    let field = |name: &str| raw.get(name).cloned().unwrap_or(Value::Null);
    let diagnostics = raw
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let first_diagnostic = diagnostics.first().map_or(Value::Null, |diagnostic| {
        serde_json::json!({
            "code": diagnostic.get("code").cloned().unwrap_or(Value::Null),
            "cause": diagnostic.get("cause").cloned().unwrap_or(Value::Null),
        })
    });
    let items = raw
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    serde_json::json!({
        "category": field("category"),
        "last_stage": field("last_stage"),
        "result": field("result"),
        "first_diagnostic": first_diagnostic,
        "items": items,
    })
}

#[implements("FR-030-AC-2")]
fn matches_version_output(
    actual: &str,
    expected: &str,
    expected_output: Option<&[String]>,
) -> bool {
    if let Some(lines) = expected_output {
        if expected == RELEASED_ARCHIVE_VERSION
            && lines.len() == 1
            && lines[0] == RELEASED_ARCHIVE_VERSION
        {
            let Some((version, revision_line)) = actual.split_once('\n') else {
                return false;
            };
            let Some(revision_line) = revision_line.strip_suffix('\n') else {
                return false;
            };
            return version == expected
                && revision_line
                    .strip_prefix("FSL revision: ")
                    .is_some_and(is_full_revision);
        }
        let mut expected_stdout = lines.join("\n");
        expected_stdout.push('\n');
        actual == expected_stdout
    } else {
        actual.split_once('\n').map_or(actual, |(line, _)| line) == expected
    }
}

fn path_values<'a>(value: &'a Value, path: &[&str]) -> Vec<&'a Value> {
    let Some((segment, rest)) = path.split_first() else {
        return vec![value];
    };
    if *segment == "*" {
        return value
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|item| path_values(item, rest))
            .collect();
    }
    value
        .get(*segment)
        .map(|next| path_values(next, rest))
        .unwrap_or_default()
}

fn show_value(value: &Value) -> String {
    match value {
        Value::String(string) => string.clone(),
        _ => value.to_string(),
    }
}

fn check_released_binary(
    examples: &Path,
    binary: &Path,
    install_page: &Path,
    expected_version: &str,
    expected_output: Option<&[String]>,
) -> Result<(), String> {
    check_glibc_requirements(binary)?;
    let container = start_container(examples, Some(binary), "ubuntu:26.04")?;
    let setup = exec(
        &container,
        "bash",
        &[
            "-e",
            "-c",
            "mkdir -p /root/.local/bin && install -m 755 /candidate-fsl /root/.local/bin/fsl",
        ],
    )?;
    if !setup.status.success() {
        return Err(format!(
            "exit {}: {}",
            status_code(&setup),
            one_line(&output_text(&setup))
        ));
    }
    let version = exec(
        &container,
        "bash",
        &["-lc", "export PATH=/root/.local/bin:$PATH && fsl --version"],
    )?;
    let output = stdout_text(&version);
    let matches = matches_version_output(&output, expected_version, expected_output);
    if !version.status.success() || !matches {
        return Err(format!(
            "exit {}: {}",
            status_code(&version),
            one_line(&output)
        ));
    }
    println!(
        "PASS {} | released artifact starts on ubuntu:26.04 and needs GLIBC <= 2.43 without GLIBC_PRIVATE | {expected_version}",
        install_page.display()
    );
    Ok(())
}

fn check_glibc_requirements(binary: &Path) -> Result<(), String> {
    let output = Command::new("readelf")
        .args(["--version-info", "--wide"])
        .arg(binary)
        .output()
        .map_err(|error| format!("could not run readelf for GLIBC check: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "readelf failed: {}",
            one_line(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    validate_glibc_version_info(&String::from_utf8_lossy(&output.stdout))?;
    Ok(())
}

fn validate_glibc_version_info(version_info: &str) -> Result<(u32, u32, u32), String> {
    let mut maximum = None;
    for token in glibc_tokens(version_info) {
        if token == "GLIBC_PRIVATE" {
            return Err("artifact requires rejected GLIBC_PRIVATE symbol version".to_owned());
        }
        if let Some(version) = parse_glibc_version(token) {
            maximum = Some(maximum.map_or(version, |known: (u32, u32, u32)| known.max(version)));
        }
    }
    let maximum = maximum.ok_or_else(|| "readelf reported no GLIBC symbol versions".to_owned())?;
    if maximum > (2, 43, 0) {
        return Err(format!(
            "artifact requires GLIBC_{}.{}.{}, above GLIBC_2.43",
            maximum.0, maximum.1, maximum.2
        ));
    }
    Ok(maximum)
}

fn glibc_tokens(source: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find("GLIBC_") {
        let candidate = &rest[index..];
        let length = candidate
            .chars()
            .take_while(|character| {
                character.is_ascii_alphanumeric() || *character == '_' || *character == '.'
            })
            .map(char::len_utf8)
            .sum::<usize>();
        if length > 6 {
            tokens.push(&candidate[..length]);
        }
        rest = &candidate[length.max(6)..];
    }
    tokens
}

fn parse_glibc_version(token: &str) -> Option<(u32, u32, u32)> {
    let version = token.strip_prefix("GLIBC_")?;
    let mut parts = version.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next().map(str::parse).transpose().ok()?.unwrap_or(0),
    ))
}

fn start_container(
    examples: &Path,
    candidate: Option<&Path>,
    base_image: &str,
) -> Result<Container, String> {
    let mount = format!(
        "type=bind,src={},dst=/candidate-examples,readonly",
        examples.display()
    );
    let mut command = Command::new("docker");
    command.args(["run", "-d", "--rm", "--mount", &mount]);
    if let Some(candidate) = candidate {
        let candidate_mount = format!(
            "type=bind,src={},dst=/candidate-fsl,readonly",
            candidate.display()
        );
        command.arg("--mount").arg(candidate_mount);
    }
    let output = command
        .args([base_image, "sleep", "infinity"])
        .output()
        .map_err(|error| format!("could not start docker: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "docker run failed: {}",
            one_line(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if id.is_empty() {
        return Err("docker run returned an empty container id".to_owned());
    }
    Ok(Container(id))
}

fn exec(container: &Container, program: &str, args: &[&str]) -> Result<Output, String> {
    Command::new("docker")
        .args(["exec", &container.0, "timeout", "3600s", program])
        .args(args)
        .output()
        .map_err(|error| format!("docker exec {program}: {error}"))
}

fn disconnect_network(container: &Container) -> Result<(), String> {
    let output = Command::new("docker")
        .args(["network", "disconnect", "bridge", &container.0])
        .output()
        .map_err(|error| format!("docker network disconnect: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "docker network disconnect failed: {}",
            one_line(&String::from_utf8_lossy(&output.stderr))
        ))
    }
}

fn status_code(output: &Output) -> i32 {
    output.status.code().unwrap_or(128)
}

fn output_text(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stderr_suffix(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.trim().is_empty() {
        String::new()
    } else {
        format!("; stderr: {}", one_line(&stderr))
    }
}

fn normalize_lines(text: &str) -> String {
    text.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn excerpt_matches(examples: &Path, system: &str, excerpt: &str) -> Result<bool, String> {
    let root = examples.join("examples").join(system);
    if !root.is_dir() {
        return Err(format!("{} is not a system directory", root.display()));
    }
    let expected = normalize_lines(excerpt);
    if expected.is_empty() {
        return Ok(false);
    }
    excerpt_matches_in(&root, &expected)
}

fn excerpt_matches_in(directory: &Path, expected: &str) -> Result<bool, String> {
    for entry in
        fs::read_dir(directory).map_err(|error| format!("{}: {error}", directory.display()))?
    {
        let entry = entry.map_err(|error| format!("{}: {error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if excerpt_matches_in(&path, expected)? {
                return Ok(true);
            }
        } else if path.is_file() {
            if let Ok(contents) = fs::read_to_string(&path) {
                if contains_contiguous_lines(&contents, expected) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn contains_contiguous_lines(file: &str, excerpt: &str) -> bool {
    let file = normalize_lines(file)
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let excerpt = normalize_lines(excerpt);
    let excerpt = excerpt.lines().collect::<Vec<_>>();
    !excerpt.is_empty()
        && file.windows(excerpt.len()).any(|window| {
            window
                .iter()
                .map(String::as_str)
                .eq(excerpt.iter().copied())
        })
}

fn failed_step(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|line| line.strip_prefix("__STEP_FAILED__").map(str::to_owned))
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fail_line(page: &Path, command: &str, expected: &str, got: &str) {
    eprintln!(
        "FAIL {} | {} | expected {} | got {}",
        page.display(),
        command,
        expected,
        got
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[test]
    fn page_examples_reads_summary_and_output_views_and_rejects_empty_fields() {
        let page = Path::new("tutorial.md");
        let source = concat!(
            "```example shop/default\n```\n",
            "```example shop/run show=\"command\" summary\n```\n",
            "```example shop/run show=\"output\" fields=\"claim_name record.result\"\n```\n",
            "```example shop/run show=\"output\" fields=\"\"\n```\n"
        );
        let (examples, issues) = page_examples(page, source);
        assert_eq!(examples.len(), 3);
        assert_eq!(examples[0].kind, ExampleKind::Command);
        assert_eq!(examples[0].show, vec!["source", "data", "command"]);
        assert_eq!(examples[1].view, OutputView::Summary);
        assert_eq!(examples[1].kind, ExampleKind::Command);
        assert_eq!(examples[2].kind, ExampleKind::Output);
        assert_eq!(
            issues
                .iter()
                .map(|issue| issue.reason.as_str())
                .collect::<Vec<_>>(),
            vec!["fields= must name at least one output field"]
        );
    }

    #[test]
    fn page_examples_reports_unparseable_example_fence() {
        let (examples, issues) = page_examples(Path::new("tutorial.md"), "```example bad\n```\n");
        assert!(examples.is_empty());
        assert_eq!(issues.len(), 1);
    }

    #[test]
    fn tutorial_pages_includes_refinement_write_a_model_and_optional_probability_page() {
        let root = std::env::temp_dir().join(format!(
            "alpha-journey-tutorial-pages-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is after the Unix epoch")
                .as_nanos()
        ));
        let tutorials = root.join(TUTORIAL_DIR);
        let learn = root.join("src/content/docs/fsl/learn");
        fs::create_dir_all(&tutorials).expect("create tutorial fixture directory");
        fs::create_dir_all(&learn).expect("create learn fixture directory");
        fs::write(learn.join("refinement.md"), "refinement page")
            .expect("write refinement fixture");
        for index in 0..6 {
            fs::write(
                tutorials.join(format!("tutorial-existing-{index}.md")),
                "tutorial page",
            )
            .expect("write existing tutorial fixture");
        }

        let without_probability =
            tutorial_pages(&root, &tutorials).expect("pages without probability");
        assert_eq!(without_probability.len(), 8);
        assert!(without_probability.contains(&Path::new(REFINEMENT_PAGE).to_path_buf()));
        assert!(without_probability.contains(&Path::new(WRITE_A_MODEL_PAGE).to_path_buf()));
        assert!(!without_probability.iter().any(|page| {
            page.file_name()
                .is_some_and(|name| name == "tutorial-probability.md")
        }));

        fs::write(
            tutorials.join("tutorial-probability.md"),
            "probability page",
        )
        .expect("write probability fixture");
        let with_probability = tutorial_pages(&root, &tutorials).expect("pages with probability");
        assert_eq!(with_probability.len(), 9);
        assert!(with_probability.iter().any(|page| {
            page.file_name()
                .is_some_and(|name| name == "tutorial-probability.md")
        }));

        fs::remove_dir_all(&root).expect("remove tutorial fixtures");
    }

    #[test]
    fn unparsed_fences_catches_misspelled_example_info() {
        let issues = unparsed_fences(Path::new("tutorial.md"), "```exmaple shop/run\n```\n");
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].line, 1);
    }

    #[test]
    fn page_literal_commands_rejects_nonzero_examples_and_defaults_to_exit_zero() {
        let source = concat!(
            "```text exit=10\nfsl check bad.fsl\nviolation\n```\n",
            "```text exit=20\nfsl check refused.fsl\nrefused\n```\n",
            "```text\nfsl --version\n0.2.0\n```\n"
        );
        let (commands, _, excerpts, issues) =
            page_literal_commands(Path::new("tutorial.md"), "shop", source);
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[0].expected_exit, 0);
        assert_eq!(commands[1].expected_exit, 0);
        assert_eq!(commands[2].expected_exit, 0);
        assert!(excerpts.is_empty());
        assert_eq!(issues.len(), 2);
        assert!(issues
            .iter()
            .all(|issue| issue.reason.contains("use an example block")));
    }

    #[test]
    fn page_literal_commands_allows_only_clone_and_cd_skips() {
        let source = "```text\ngit clone examples\ncd examples/shop\n```\n";
        let (commands, skips, excerpts, issues) =
            page_literal_commands(Path::new("tutorial.md"), "shop", source);
        assert!(commands.is_empty());
        assert_eq!(skips.len(), 1);
        assert!(excerpts.is_empty());
        assert!(issues.is_empty());
    }

    #[test]
    fn model_generator_command_runs_from_the_examples_root_and_compares_the_model() {
        let source = "```text\nnode tools/model.mjs tools/models/library.mjs examples/library/model/library.semantic-ir.json\n```\n";
        let (commands, skips, excerpts, issues) =
            page_literal_commands(Path::new("guide.md"), "library", source);
        assert_eq!(commands.len(), 1);
        assert!(skips.is_empty() && excerpts.is_empty() && issues.is_empty());
        let shell = literal_shell_command(&commands[0]);
        assert!(shell.starts_with("cd /candidate-examples && "));
        assert!(shell.contains(
            "node tools/model.mjs tools/models/library.mjs /tmp/journey-model.json && cmp /tmp/journey-model.json examples/library/model/library.semantic-ir.json"
        ));
    }

    #[test]
    fn other_literal_commands_run_from_their_system_folder() {
        let source = "```text\nfsl --version\n```\n";
        let (commands, _, _, _) = page_literal_commands(Path::new("guide.md"), "shop", source);
        assert_eq!(
            literal_shell_command(&commands[0]),
            "cd /candidate-examples/examples/shop && export PATH=/root/.local/bin:$PATH && fsl --version"
        );
    }

    #[test]
    fn steps_file_fences_are_listed_and_not_reported_as_unparsed() {
        let source = "1. Describe it.\n\n   ```steps file=tools/models/library.mjs\n   ```\n";
        assert_eq!(
            page_step_files(source),
            vec![(3, "tools/models/library.mjs".to_owned())]
        );
        assert!(unparsed_fences(Path::new("guide.md"), source).is_empty());
        assert_eq!(
            unparsed_fences(Path::new("guide.md"), "```steps other\n```\n").len(),
            1
        );
    }

    #[test]
    fn page_literal_commands_treats_other_text_as_a_file_excerpt() {
        let source = "```text\ninvariant R { true }\n```\n";
        let (commands, skips, excerpts, issues) =
            page_literal_commands(Path::new("tutorial.md"), "shop", source);
        assert!(commands.is_empty());
        assert!(skips.is_empty());
        assert_eq!(excerpts.len(), 1);
        assert_eq!(excerpts[0].text, "invariant R { true }");
        assert!(issues.is_empty());
    }

    #[test]
    fn manifest_cases_unescapes_quoted_commands() {
        let cases = manifest_cases(
            r#"[[case]]
id = "quoted"
rule = "R"
file = "rules/a.fsl"
command = "run data/\"quoted\".json"
status = "running"
expect_exit = 10
"#,
        );
        assert_eq!(cases["quoted"].command, "run data/\"quoted\".json");
        assert_eq!(cases["quoted"].expected_exit, 10);
    }

    #[trace("FR-031-AC-4")]
    #[test]
    fn stranger_release_uses_the_manifest_case_and_requires_its_actual_replay() {
        let manifest = r#"[[case]]
id = "refinement-charge-twice"
rule = "DuplicateChargesAgain"
command = "analyze requests/analyze/client-charges-twice.json"
file = "rules/refinement-charge-twice.fsl"
status = "running"
expect_exit = 10
"#;
        let case = stranger_replay_case(manifest).expect("selected manifest case");
        assert_eq!(case.command, STRANGER_REPLAY_COMMAND);
        assert_eq!(case.expected_exit, 10);

        let output = serde_json::json!({
            "items": [{
                "claim_name": STRANGER_REPLAY_RULE,
                "replay": {
                    "status": "reproduced-with-evaluated-witness",
                    "target": {"refinement": STRANGER_REPLAY_RULE}
                }
            }]
        });
        assert_eq!(
            require_reproduced_replay(&output.to_string(), STRANGER_REPLAY_RULE)
                .expect("actual replay result"),
            output["items"][0]["replay"]
        );

        let not_reproduced = serde_json::json!({
            "items": [{
                "claim_name": STRANGER_REPLAY_RULE,
                "replay": {
                    "status": "inconclusive",
                    "target": {"refinement": STRANGER_REPLAY_RULE},
                    "cause": {}
                }
            }]
        });
        assert!(
            require_reproduced_replay(&not_reproduced.to_string(), STRANGER_REPLAY_RULE)
                .expect_err("false replay must fail")
                .contains("replay status is not reproduced-with-evaluated-witness")
        );
    }

    #[trace("FR-031-AC-4")]
    #[test]
    fn stranger_release_rejects_a_different_manifest_case_or_replay_target() {
        let manifest = r#"[[case]]
id = "refinement-charge-twice"
rule = "OtherRule"
command = "analyze requests/analyze/client-charges-twice.json"
file = "rules/refinement-charge-twice.fsl"
status = "running"
expect_exit = 10
"#;
        assert!(stranger_replay_case(manifest)
            .expect_err("different rule is not the selected case")
            .contains("must be running rule"));

        let wrong_target = serde_json::json!({
            "items": [{
                "claim_name": STRANGER_REPLAY_RULE,
                "replay": {
                    "status": "reproduced-with-evaluated-witness",
                    "target": {"refinement": "OtherRule"}
                }
            }]
        });
        assert!(
            require_reproduced_replay(&wrong_target.to_string(), STRANGER_REPLAY_RULE)
                .expect_err("different replay target must fail")
                .contains("does not target refinement DuplicateChargesAgain")
        );
    }

    #[test]
    fn render_output_supports_summary_and_output_fields() {
        let value: Value = serde_json::from_str(
            r#"{"items":[{"claim_name":"C","record":{"result":"refuted"},"counterexample":{"kind":"formula"}}]}"#,
        )
        .unwrap();
        assert_eq!(
            render_output(&value, 10, &OutputView::Summary).unwrap(),
            "C: refuted, exit 10"
        );
        assert_eq!(
            render_output(&value, 20, &OutputView::Summary).unwrap(),
            "C: refuted, exit 20"
        );
        assert_eq!(
            render_output(
                &value,
                10,
                &OutputView::Fields(vec![
                    "claim_name".to_owned(),
                    "counterexample.kind".to_owned()
                ])
            )
            .unwrap(),
            "claim_name: C\ncounterexample.kind: formula"
        );
    }

    #[test]
    fn install_step_ids_selects_candidate_and_release_routes() {
        let page = concat!(
            "## Download the prebuilt driver\n```steps prerequisites node\n",
            "## Install the FSL driver from a release\n```steps driver-target driver-download\n",
            "## Build the driver from source\n```steps build-tools rust driver-source\n",
            "## Run the examples\n```steps clone check\n"
        );
        assert_eq!(install_step_ids(page, true), vec!["prerequisites", "clone"]);
        assert_eq!(
            install_step_ids(page, false),
            vec![
                "prerequisites",
                "node",
                "driver-target",
                "driver-download",
                "clone",
                "check"
            ]
        );
    }

    /// Provenance: QSL-3161.
    #[test]
    fn expected_version_reads_current_install_page_wording_and_keeps_old_forms() {
        let current =
            "The v0.1.4 release prints `0.1.4`. Version 0.2.0 also prints the pinned FSL revision.";
        assert_eq!(expected_version(current).as_deref(), Some("0.2.0"));
        assert_eq!(
            expected_version("FSL v0.2.0 release").as_deref(),
            Some("0.2.0")
        );
        assert_eq!(
            expected_version("The latest published driver release is v0.2.0.").as_deref(),
            Some("0.2.0")
        );
    }

    /// Provenance: QSL-3161.
    #[test]
    fn expected_version_requires_a_documented_version() {
        assert_eq!(expected_version("The FSL release is ready."), None);
        assert_eq!(expected_version("Version current is pending."), None);
    }

    #[trace("FR-030-AC-2")]
    #[test]
    fn candidate_version_output_matches_every_pinned_line() {
        let expected = vec![
            "0.2.0".to_owned(),
            "FSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619".to_owned(),
        ];

        assert!(matches_version_output(
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n",
            "0.2.0",
            Some(&expected)
        ));
        assert!(!matches_version_output("0.2.0\n", "0.2.0", Some(&expected)));
        assert!(!matches_version_output(
            "0.2.0\nFSL revision: wrong\n",
            "0.2.0",
            Some(&expected)
        ));
        assert!(!matches_version_output(
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\nextra\n",
            "0.2.0",
            Some(&expected)
        ));
    }

    #[trace("FR-030-AC-2")]
    #[test]
    fn documented_v020_version_accepts_a_well_formed_revision_line() {
        assert!(matches_version_output(
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n",
            "0.2.0",
            Some(&["0.2.0".to_owned()])
        ));
        assert!(!matches_version_output(
            "0.2.0\nFSL revision: not-a-revision\n",
            "0.2.0",
            Some(&["0.2.0".to_owned()])
        ));
        assert!(!matches_version_output(
            "0.1.4\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n",
            "0.1.4",
            Some(&["0.1.4".to_owned()])
        ));
        assert!(!matches_version_output(
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n",
            "0.2.0",
            Some(&[
                "0.2.0".to_owned(),
                "FSL revision: 0000000000000000000000000000000000000000".to_owned(),
            ])
        ));
    }

    #[trace("FR-030-AC-2")]
    #[test]
    fn candidate_version_output_rejects_whitespace_and_newline_variants() {
        let expected = vec![
            "0.2.0".to_owned(),
            "FSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619".to_owned(),
        ];

        for padded in [
            " 0.2.0 \nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619 \n",
            "\n0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n",
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619",
            "0.2.0\nFSL revision: 754627bdbc664a8544d0f4423dc67e53babb1619\n\n",
        ] {
            assert!(!matches_version_output(padded, "0.2.0", Some(&expected)));
        }
    }

    #[trace("FR-030-AC-2")]
    #[test]
    fn expected_revision_must_be_a_full_hex_sha() {
        assert!(is_full_revision("cb1ea781364a4febf8c87fd715fc82a0d245cabc"));
        assert!(is_full_revision("CB1EA781364A4FEBF8C87FD715FC82A0D245CABC"));
        assert!(!is_full_revision(
            "cb1ea781364a4febf8c87fd715fc82a0d245cabc0"
        ));
        assert!(!is_full_revision("cb1ea781364a4febf8c87fd715fc82a0d245cab"));
        assert!(!is_full_revision(
            "cb1ea781364a4febf8c87fd715fc82a0d245cabz"
        ));
        assert!(!is_full_revision("*"));
    }

    #[cfg(target_os = "linux")]
    #[trace("FR-031-AC-3")]
    #[test]
    fn stranger_timeout_terminates_and_reaps_the_owned_host_child() {
        let child = Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn stalled child");
        let pid = child.id();
        let error = wait_bounded(child, Duration::ZERO).expect_err("deadline must fail");
        assert!(error.contains("exceeded deadline"), "{error}");
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "timed-out child was not reaped"
        );
        let status = run_bounded(
            Command::new("sh").args(["-c", "exit 17"]),
            Duration::from_secs(5),
        )
        .expect("ordinary failure status");
        assert_eq!(status.code(), Some(17));
    }

    #[trace("FR-031-AC-3")]
    #[test]
    #[ignore = "QSL-2845 timeout/cleanup lane requires local Docker with cached ubuntu:26.04"]
    fn stranger_timeout_reaches_container_cleanup_with_stalled_steps_and_full_stdin() {
        for stage in ["driver-download", "candidate-check"] {
            let config =
                TemporaryDirectory::create("stranger-timeout-docker").expect("empty Docker config");
            let output = Command::new("docker")
                .env("DOCKER_CONFIG", config.path())
                .args([
                    "run",
                    "-d",
                    "--rm",
                    "--pull=never",
                    "--network=none",
                    "ubuntu:26.04",
                    "sleep",
                    "infinity",
                ])
                .output()
                .expect("start local timeout container");
            assert!(output.status.success(), "{}", stderr_text(&output));
            let id = stdout_text(&output).trim().to_owned();
            assert!(!id.is_empty());
            // The unread tail exceeds pipe capacity while the first command stalls.
            let script = format!(
                "printf '%s\n' '{stage}'\nsleep infinity\n{}",
                "# padding\n".repeat(131072)
            );
            let error = execute_stranger_script(
                &Container(id.clone()),
                &script,
                Duration::from_millis(100),
            )
            .expect_err("stalled step must time out");
            assert!(
                error.contains("124") || error.contains("deadline"),
                "{stage}: {error}"
            );
            let inspect = Command::new("docker")
                .args(["inspect", &id])
                .output()
                .expect("inspect cleanup");
            assert!(
                !inspect.status.success(),
                "{stage}: timed-out container still exists"
            );
        }
    }

    fn stranger_fixture(
        launcher: bool,
        wrong_revision: bool,
        fail_check: bool,
        corrupt_checksum: bool,
    ) -> Output {
        let root = TemporaryDirectory::create("stranger-harness").expect("fixture directory");
        let utilities = root.path().join("utilities");
        fs::create_dir(&utilities).expect("utility directory");
        let shasum = std::env::split_paths(&env::var_os("PATH").expect("test PATH"))
            .map(|directory| directory.join("shasum"))
            .find(|path| path.is_file())
            .expect("shasum is installed for the checksum fixture");
        std::os::unix::fs::symlink(shasum, utilities.join("sha256sum"))
            .expect("sha256sum-compatible utility");
        let payload = root.path().join("payload");
        fs::create_dir(&payload).expect("payload");
        fs::create_dir(root.path().join("download")).expect("download");
        let revision = if wrong_revision {
            "b".repeat(40)
        } else {
            "a".repeat(40)
        };
        let fsl = format!("#!/bin/sh\ncase \"$1\" in\n--version) printf '%s\\n' '9.8.7' 'FSL revision: {revision}' ;;\ncheck) echo STRANGER_CHECK_INVOKED; exit {} ;;\n*) exit 99 ;;\nesac\n", if fail_check { 20 } else { 0 });
        fs::write(payload.join("fsl"), fsl).expect("fsl fixture");
        fs::set_permissions(payload.join("fsl"), fs::Permissions::from_mode(0o755))
            .expect("executable");
        let mut programs = vec!["fsl"];
        if launcher {
            fs::write(payload.join("fsl-plugin-launch"), "#!/bin/sh\nexit 0\n").expect("launcher");
            fs::set_permissions(
                payload.join("fsl-plugin-launch"),
                fs::Permissions::from_mode(0o755),
            )
            .expect("executable");
            programs.push("fsl-plugin-launch");
        }
        let archive = root.path().join("fixture.tar.gz");
        assert!(Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&payload)
            .args(programs)
            .status()
            .expect("tar")
            .success());
        let source = format!(
            r#"```bash step=prerequisites
true
```
```bash step=driver-target
repo=https://github.com/agent-ix/filament-driver
selected="$repo/releases/latest"
test "$selected" = "$repo/releases/tag/v9.8.7"
archive=fixture.tar.gz
cd '{}/download'
```
```bash step=driver-download
cp '{}' "$archive"
sha256sum "$archive" > SHA256SUMS.txt
{}
```
```bash step=driver-verify
grep " $archive\$" SHA256SUMS.txt | sha256sum --check -
```
```bash step=driver-install
mkdir -p "$HOME/.local/bin"
tar -xzf "$archive" -C "$HOME/.local/bin" fsl fsl-plugin-launch
export PATH="$HOME/.local/bin:$PATH"
cd "$HOME"
fsl --version
```
"#,
            root.path().display(),
            archive.display(),
            if corrupt_checksum {
                "printf corrupt >> \"$archive\""
            } else {
                "true"
            }
        );
        let script =
            stranger_install_script(&source, "v9.8.7", "9.8.7", &"a".repeat(40)).expect("assemble");
        Command::new("bash")
            .args(["-c", &script])
            .env_clear()
            .env("HOME", root.path().join("home"))
            .env("PATH", format!("{}:/usr/bin:/bin", utilities.display()))
            .output()
            .expect("run install script")
    }

    #[trace("FR-031-AC-1", "FR-031-AC-2")]
    #[test]
    fn stranger_install_harness_checks_both_programs_version_and_verb() {
        let output = stranger_fixture(true, false, false, false);
        assert!(output.status.success(), "{}", stderr_text(&output));
        assert!(stdout_text(&output).contains("fixture.tar.gz: OK"));
        assert!(stdout_text(&output).contains("STRANGER_CHECK_INVOKED"));
    }

    #[trace("FR-031-AC-3")]
    #[test]
    fn stranger_install_harness_rejects_archive_without_launcher() {
        let output = stranger_fixture(false, false, false, false);
        assert!(!output.status.success());
        assert!(
            stderr_text(&output).contains("fsl-plugin-launch"),
            "{}",
            stderr_text(&output)
        );
        assert!(!stdout_text(&output).contains("FSL revision:"));
    }

    #[trace("FR-031-AC-3")]
    #[test]
    fn stranger_install_harness_rejects_checksum_revision_and_verb_failures() {
        for (wrong_revision, fail_check, corrupt_checksum) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let output = stranger_fixture(true, wrong_revision, fail_check, corrupt_checksum);
            assert!(!output.status.success(), "accepted revision={wrong_revision}, verb={fail_check}, checksum={corrupt_checksum}");
            if corrupt_checksum {
                assert!(
                    stdout_text(&output).contains("FAILED"),
                    "{}",
                    stdout_text(&output)
                );
            }
        }
    }

    #[trace("FR-031-AC-3")]
    #[test]
    fn stranger_install_rejects_unsafe_tags_mismatches_and_missing_steps() {
        for tag in ["latest", "v", "v1;id", "v$(id)", "v1/../../x"] {
            assert!(stranger_install_script("", tag, "1", &"a".repeat(40)).is_err());
        }
        assert!(stranger_install_script("", "v1", "2", &"a".repeat(40)).is_err());
        assert!(stranger_install_script("", "v1", "1", "abc").is_err());
        assert!(stranger_install_script("", "v1", "1", &"a".repeat(40))
            .expect_err("missing block")
            .contains("driver-target"));
    }

    #[trace("FR-030-AC-5")]
    #[test]
    fn archive_listing_requires_both_installed_programs() {
        assert!(missing_install_programs("fsl\nfsl-plugin-launch\n").is_empty());
        assert_eq!(missing_install_programs("fsl\n"), vec!["fsl-plugin-launch"]);
        assert_eq!(
            missing_install_programs("unrelated\n"),
            vec!["fsl", "fsl-plugin-launch"]
        );
    }

    #[trace("FR-030-AC-3", "FR-030-AC-4")]
    #[test]
    fn failed_tutorial_attempt_still_counts_as_checked() {
        let mut stats = GateStats::default();

        assert!(!record_tutorial_attempt(&mut stats, false));
        assert_eq!(stats.checked, 1);
        assert_eq!(stats.tutorial_commands, 1);
    }

    #[test]
    fn released_glibc_policy_accepts_up_to_243_and_rejects_private_or_newer() {
        assert_eq!(
            validate_glibc_version_info("Version needs: GLIBC_2.3 GLIBC_2.43"),
            Ok((2, 43, 0))
        );
        assert!(validate_glibc_version_info("GLIBC_2.44").is_err());
        assert!(validate_glibc_version_info("GLIBC_2.40 GLIBC_PRIVATE")
            .unwrap_err()
            .contains("GLIBC_PRIVATE"));
        assert!(validate_glibc_version_info("no symbol versions").is_err());
    }

    #[test]
    fn recorded_outcome_projection_matches_examples_runner_shape() {
        let raw = serde_json::json!({
            "format": "filament-outcome/1",
            "category": "refusal",
            "last_stage": "S2",
            "result": null,
            "diagnostics": [{
                "code": "wrong_snapshot",
                "cause": "wrong-observation",
                "message": "message text is not projected"
            }],
            "items": []
        });
        assert_eq!(
            project_recorded_outcome(&raw),
            serde_json::json!({
                "category": "refusal",
                "last_stage": "S2",
                "result": null,
                "first_diagnostic": {
                    "code": "wrong_snapshot",
                    "cause": "wrong-observation"
                },
                "items": []
            })
        );
        assert_eq!(
            project_recorded_outcome(&serde_json::json!({ "format": "other" })),
            serde_json::json!({ "outcome": null })
        );
    }

    #[test]
    fn version_output_without_expected_lines_compares_first_line() {
        let actual = "0.2.0\nFSL revision: build-specific\n";
        assert!(matches_version_output(actual, "0.2.0", None));
        assert!(!matches_version_output(
            actual,
            "0.2.0",
            Some(&["0.2.0".to_owned()])
        ));
        assert!(!matches_version_output(actual, "0.2.1", None));
        assert!(!matches_version_output("FSL revision: xyz", "0.2.0", None));
    }

    #[test]
    fn step_blocks_reads_named_bash_blocks() {
        let blocks =
            step_blocks("```bash step=one\necho one\n```\n```bash step=two\necho two\n```\n");
        assert_eq!(blocks["one"], "echo one");
        assert_eq!(blocks["two"], "echo two");
    }

    #[test]
    fn literal_output_normalization_preserves_indentation() {
        assert_eq!(normalize_lines("  first  \nsecond\n"), "  first\nsecond");
    }

    #[test]
    fn file_excerpt_match_requires_contiguous_lines_and_trims_only_trailing_space() {
        let file = "before\n  first  \nsecond\nafter\n";
        assert!(contains_contiguous_lines(file, "  first\nsecond  "));
        assert!(!contains_contiguous_lines(file, "first\nsecond"));
        assert!(!contains_contiguous_lines(file, "  first\nafter"));
    }

    #[test]
    fn trim_rule_matches_the_docs_source_part() {
        let source = "// explanation\nimport shop\ninvariant R on Shop::Order { true }\ninvariant Other { false }\n";
        assert_eq!(
            trim_rule(source, "R"),
            "invariant R on Shop::Order { true }"
        );
    }
}
