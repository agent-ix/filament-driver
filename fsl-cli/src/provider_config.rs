// SPDX-License-Identifier: AGPL-3.0-or-later
//! Strict caller-selected provider configuration from FSpec FR-561.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use filament_exact::{Cancel, Stop, StorageBudget, StorageLease};
use fsl_analyze::provider::ProviderLimits;
use fsl_replay_base::outcome::label::Operation;
use ix_trace_rs::implements;
use serde::{Deserialize, Deserializer};

use crate::options::{self, Scanned};
use crate::usage_error::UsageError;

pub(crate) const FORMAT: &str = "filament.provider-config/v1";

/// The `--provider-config` path and `--provider-limit` set of one
/// provider-routing verb (FSL FR-287, FR-964; FR-006). Every limit the
/// caller does not give keeps FR-287's default.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProviderArguments {
    /// The FSpec FR-561 document the caller named, if any.
    pub config: Option<PathBuf>,
    /// The run's one limit set (FSpec FR-777).
    pub limits: ProviderLimits,
    /// The limit names the caller gave, each at most once.
    named: BTreeSet<String>,
}

/// A verb option the verb cannot accept.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OptionRefusal {
    /// A usage refusal written as the verb's typed `invalid-request`
    /// document, such as `--provider-config` without a path or given twice.
    Usage(String),
    /// A refusal with empty stdout and the message on stderr, exit 20: a
    /// `--provider-limit` FSL FR-287 refuses (FR-006), or a repeated
    /// `--integer-division` (FSL FR-767).
    Quiet(String),
}

impl From<String> for OptionRefusal {
    fn from(message: String) -> Self {
        Self::Usage(message)
    }
}

impl From<UsageError> for OptionRefusal {
    fn from(error: UsageError) -> Self {
        Self::Usage(error.to_string())
    }
}

impl ProviderArguments {
    /// Whether the caller gave either provider option.
    pub(crate) fn given(&self) -> bool {
        self.config.is_some() || !self.named.is_empty()
    }

    /// Whether `max_memory_bytes` appeared, even when its value equals the default.
    pub(crate) fn memory_limit_requested(&self) -> bool {
        self.named.contains("max_memory_bytes")
    }

    /// Read every provider option the scan found: `--provider-config` once
    /// and each `--provider-limit` (FSL FR-287, FR-964; FR-006).
    pub(crate) fn take_all(&mut self, scanned: &Scanned) -> Result<(), OptionRefusal> {
        for (name, value) in &scanned.options {
            let Some(value) = value else { continue };
            match *name {
                options::PROVIDER_CONFIG => {
                    self.config = Some(PathBuf::from(value));
                }
                options::PROVIDER_LIMIT => {
                    let argument = value.to_string_lossy().into_owned();
                    self.set_limit(&argument).map_err(|reason| {
                        OptionRefusal::Quiet(format!(
                            "invalid-request: {name} `{argument}` {reason}"
                        ))
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Set one FR-287 limit from `name=value`.
    fn set_limit(&mut self, argument: &str) -> Result<(), &'static str> {
        let (name, value) = argument
            .split_once('=')
            .ok_or("is not of the form name=value")?;
        let value = limit_value(value)?;
        let slot = self
            .limits
            .named_mut(name)
            .ok_or("names no provider limit")?;
        if !self.named.insert(name.to_owned()) {
            return Err("names a limit already given");
        }
        *slot = value;
        Ok(())
    }
}

/// An FR-287 limit value: a decimal count in `1..=2^53-1` with no sign,
/// leading zero or unit.
fn limit_value(value: &str) -> Result<u64, &'static str> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("has a value that is not a decimal count");
    }
    if value.starts_with('0') {
        return Err("has a value that is zero or has a leading zero");
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|value| *value <= ProviderLimits::MAX_VALUE)
        .ok_or("has a value above 9007199254740991")
}

/// The complete provider document named by `--provider-config`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderConfig {
    pub format: String,
    #[serde(deserialize_with = "provider_entries")]
    pub providers: Vec<ProviderEntry>,
    #[serde(default, deserialize_with = "linked_selection")]
    pub linked_smt: Option<LinkedSmtConfig>,
}

/// The executable selection for the existing linked SMT adapter.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct LinkedSmtConfig {
    pub cvc5_path: PathBuf,
    #[serde(default, deserialize_with = "present")]
    pub z3_path: Option<PathBuf>,
}

/// Keep Serde's object field handling while refusing its positional struct input.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a configuration object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Object<T>, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

fn linked_selection<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<LinkedSmtConfig>, D::Error> {
    Object::<LinkedSmtConfig>::deserialize(deserializer).map(|Object(selection)| Some(selection))
}

fn provider_entries<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ProviderEntry>, D::Error> {
    let entries = Vec::<Object<ProviderEntry>>::deserialize(deserializer)?;
    Ok(entries.into_iter().map(|Object(entry)| entry).collect())
}

/// Deserialize an optional member as its concrete type whenever it is present.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// One configured executable and its verbatim argument vector.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderEntry {
    pub path: PathBuf,
    #[serde(default)]
    pub arguments: Vec<String>,
}

/// Why an explicitly selected provider configuration could not be loaded.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProviderConfigError {
    #[error("could not read `{path}` as UTF-8 JSON: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[cfg(target_os = "linux")]
    #[error("provider configuration custody stopped: {0:?}")]
    Stopped(Stop),
    #[error("`{path}` has invalid provider configuration at `{member}`: {source}")]
    Json {
        path: String,
        member: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("`{path}` has unsupported provider configuration format `{format}`")]
    UnsupportedFormat { path: String, format: String },
    #[error("`{path}` provider entry {index} has a blank path at `providers[{index}].path`")]
    BlankPath { path: String, index: usize },
    #[error("`{path}` provider entry {index} path `{executable}` does not exist")]
    MissingExecutable {
        path: String,
        index: usize,
        executable: String,
    },
    #[error("`{path}` member `linked_smt` is only available on `analyze`")]
    SolverSelectionUnavailable { path: String },
    #[error("`{path}` has a blank executable path at `{member}`")]
    BlankSolverPath { path: String, member: &'static str },
    #[error("`{path}` could not resolve `{member}`: {source}")]
    ResolveSolverPath {
        path: String,
        member: &'static str,
        #[source]
        source: std::io::Error,
    },
}

/// Read and validate only the caller-named FR-561 JSON document.
#[implements(
    "FR-006-AC-24",
    "FR-006-AC-36",
    "FSpec-FR-561-AC-4",
    "FSpec-FR-561-AC-5"
)]
pub(crate) fn load(
    path: &Path,
    operation: Operation,
) -> Result<ProviderConfig, ProviderConfigError> {
    let contents = fs::read_to_string(path).map_err(|source| ProviderConfigError::Read {
        path: path.display().to_string(),
        source,
    })?;
    parse(path, operation, &contents)
}

/// Read and decode configuration under the existing proof worker account.
/// The returned reservation funds the decoded configuration through startup.
#[cfg(target_os = "linux")]
#[implements("FSpec-FR-833-AC-27", "FSpec-FR-833-AC-28", "FSpec-FR-561-AC-4")]
pub(crate) fn load_for_proof(
    path: &Path,
    cancel: &Cancel,
    storage: &StorageBudget,
) -> Result<(ProviderConfig, StorageLease), ProviderConfigError> {
    use std::io::{self, Read};

    const CHUNK_BYTES: usize = 8192;
    let read_error = |source| ProviderConfigError::Read {
        path: path.display().to_string(),
        source,
    };
    let poll = || {
        cancel.poll();
        cancel.cause().map_or(Ok(()), |cause| {
            Err(ProviderConfigError::Stopped(Stop::Cancelled { cause }))
        })
    };
    poll()?;
    let _scratch = storage
        .reserve(CHUNK_BYTES as u64)
        .map_err(ProviderConfigError::Stopped)?;
    let mut file = fs::File::open(path).map_err(read_error)?;
    let mut lease = storage.reserve(0).map_err(ProviderConfigError::Stopped)?;
    let mut contents: Vec<u8> = Vec::new();
    let mut scratch = [0; CHUNK_BYTES];
    loop {
        poll()?;
        let count = match file.read(&mut scratch) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(read_error(error)),
        };
        let required = contents
            .len()
            .checked_add(count)
            .ok_or_else(|| read_error(io::Error::from(io::ErrorKind::OutOfMemory)))?;
        if required > contents.capacity() {
            let doubled = contents.capacity().saturating_mul(2).max(required);
            let capacity = if lease.resize(filament_exact::length_amount(doubled)).is_ok() {
                doubled
            } else {
                lease
                    .resize(filament_exact::length_amount(required))
                    .map_err(ProviderConfigError::Stopped)?;
                required
            };
            contents
                .try_reserve_exact(capacity - contents.len())
                .map_err(|error| read_error(io::Error::new(io::ErrorKind::OutOfMemory, error)))?;
            lease
                .resize(filament_exact::length_amount(contents.capacity()))
                .map_err(ProviderConfigError::Stopped)?;
        }
        contents.extend_from_slice(&scratch[..count]);
    }
    poll()?;
    let text = std::str::from_utf8(&contents)
        .map_err(|error| read_error(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    // Compact entries expand into typed vector slots, paths and String
    // owners. Fund that representation before passing bytes to Serde.
    let retained = storage
        .reserve(filament_exact::length_amount(contents.len()).saturating_mul(32))
        .map_err(ProviderConfigError::Stopped)?;
    let config = parse(path, Operation::Prove, text)?;
    poll()?;
    Ok((config, retained))
}

fn parse(
    path: &Path,
    operation: Operation,
    contents: &str,
) -> Result<ProviderConfig, ProviderConfigError> {
    let display_path = path.display().to_string();
    let mut deserializer = serde_json::Deserializer::from_str(contents);
    let Object(mut config): Object<ProviderConfig> =
        serde_path_to_error::deserialize(&mut deserializer).map_err(|error| {
            ProviderConfigError::Json {
                path: display_path.clone(),
                member: error.path().to_string(),
                source: error.into_inner(),
            }
        })?;
    deserializer
        .end()
        .map_err(|source| ProviderConfigError::Json {
            path: display_path.clone(),
            member: "<document>".to_owned(),
            source,
        })?;
    if config.format != FORMAT {
        return Err(ProviderConfigError::UnsupportedFormat {
            path: display_path,
            format: config.format,
        });
    }
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    if let Some(selection) = &mut config.linked_smt {
        if operation != Operation::Analyze {
            return Err(ProviderConfigError::SolverSelectionUnavailable { path: display_path });
        }
        selection.cvc5_path = resolve_solver_path(
            &selection.cvc5_path,
            config_dir,
            &display_path,
            "linked_smt.cvc5_path",
        )?;
        if let Some(z3_path) = &mut selection.z3_path {
            *z3_path =
                resolve_solver_path(z3_path, config_dir, &display_path, "linked_smt.z3_path")?;
        }
    }
    for (index, provider) in config.providers.iter().enumerate() {
        if provider.path.to_string_lossy().trim().is_empty() {
            return Err(ProviderConfigError::BlankPath {
                path: display_path,
                index,
            });
        }
    }
    for (index, provider) in config.providers.iter_mut().enumerate() {
        if provider.path.is_relative() {
            provider.path = config_dir.join(&provider.path);
        }
        // FSpec FR-561-AC-2: a path that does not exist refuses naming it,
        // before any plugin starts.
        if !provider.path.exists() {
            return Err(ProviderConfigError::MissingExecutable {
                path: display_path,
                index,
                executable: provider.path.display().to_string(),
            });
        }
    }
    Ok(config)
}

fn resolve_solver_path(
    executable: &Path,
    config_dir: &Path,
    display_path: &str,
    member: &'static str,
) -> Result<PathBuf, ProviderConfigError> {
    if executable.to_string_lossy().trim().is_empty() {
        return Err(ProviderConfigError::BlankSolverPath {
            path: display_path.to_owned(),
            member,
        });
    }
    if executable.is_absolute() {
        return Ok(executable.to_owned());
    }
    // An absolute path prevents PATH lookup when the configuration sits in the working directory.
    std::path::absolute(config_dir.join(executable)).map_err(|source| {
        ProviderConfigError::ResolveSolverPath {
            path: display_path.to_owned(),
            member,
            source,
        }
    })
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    reason = "invalid fixture data should fail the test"
)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;
    use std::ffi::OsString;

    const VALID: &str = r#"{
        "format":"filament.provider-config/v1",
        "providers":[{"path":"/tmp/provider", "arguments":["--mode", "test"]}]
    }"#;

    #[cfg(target_os = "linux")]
    #[test]
    #[trace("FSpec-FR-833-AC-27", "FSpec-FR-833-AC-28")]
    fn proof_config_funds_custody_and_refuses_over_limit_before_decode() {
        let directory = tempfile::tempdir().expect("private config fixture");
        let path = directory.path().join("config.json");
        fs::write(
            &path,
            r#"{"format":"filament.provider-config/v1","providers":[]}"#,
        )
        .expect("small provider configuration");
        let budget = StorageBudget::new(filament_exact::StorageClass::Workspace, 16 * 1024);
        let cancel = Cancel::new();
        let (config, lease) = load_for_proof(&path, &cancel, &budget).expect("bounded config");
        assert!(config.providers.is_empty());
        assert_eq!(budget.live(), lease.bytes());
        drop(lease);
        assert_eq!(budget.live(), 0);

        fs::write(&path, vec![b'x'; 16 * 1024]).expect("oversized configuration");
        assert!(matches!(
            load_for_proof(&path, &cancel, &budget),
            Err(ProviderConfigError::Stopped(Stop::Physical(_)))
        ));
        assert_eq!(budget.live(), 0);
    }

    #[test]
    fn parses_optional_arguments_and_empty_provider_list() {
        let config: ProviderConfig = serde_json::from_str(VALID).expect("valid config");
        assert_eq!(config.format, FORMAT);
        assert_eq!(config.providers[0].path, PathBuf::from("/tmp/provider"));
        assert_eq!(config.providers[0].arguments, ["--mode", "test"]);
        let no_arguments: ProviderConfig = serde_json::from_str(
            r#"{"format":"filament.provider-config/v1","providers":[{"path":"p"}]}"#,
        )
        .expect("arguments are optional");
        assert!(no_arguments.providers[0].arguments.is_empty());
        let empty: ProviderConfig =
            serde_json::from_str(r#"{"format":"filament.provider-config/v1","providers":[]}"#)
                .expect("empty providers are valid");
        assert!(empty.providers.is_empty());
    }

    #[test]
    fn rejects_missing_members_unknown_members_bad_paths_and_wrong_arguments() {
        for malformed in [
            r#"{"providers":[]}"#,
            r#"{"format":"filament.provider-config/v1"}"#,
            r#"{"format":"filament.provider-config/v1","providers":[],"extra":1}"#,
            r#"{"format":"filament.provider-config/v1","providers":[{}]}"#,
            r#"{"format":"filament.provider-config/v1","providers":[{"path":"p","arguments":[1]}]}"#,
            r#"{"format":"filament.provider-config/v1","providers":[{"path":"p","extra":true}]}"#,
            "{ malformed",
        ] {
            assert!(
                serde_json::from_str::<ProviderConfig>(malformed).is_err(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn named_file_loader_reports_missing_malformed_and_unsupported_format() {
        let directory = tempfile::tempdir().expect("create isolated config directory");
        let missing = load(&directory.path().join("missing.json"), Operation::Analyze)
            .expect_err("missing named file is refused");
        assert!(missing.to_string().contains("could not read"));

        let path = directory.path().join("config.json");
        fs::write(&path, "{ malformed").expect("write malformed JSON");
        assert!(load(&path, Operation::Analyze)
            .expect_err("malformed data is refused")
            .to_string()
            .contains("invalid"));

        fs::write(&path, r#"{"format":"future","providers":[]}"#)
            .expect("write a different format");
        assert!(load(&path, Operation::Analyze)
            .expect_err("different format is refused")
            .to_string()
            .contains("unsupported"));
    }

    #[trace(
        "FR-006-AC-24",
        "FR-006-AC-36",
        "FSpec-FR-561-AC-2",
        "FSpec-FR-561-AC-4"
    )]
    #[test]
    fn linked_smt_config_admits_only_analyze_and_resolves_absent_solver_paths() {
        let directory = tempfile::tempdir().expect("create isolated config directory");
        let path = directory.path().join("config.json");
        let plugin = directory.path().join("plugin");
        fs::write(&plugin, []).expect("create plugin entry path");
        fs::write(
            &path,
            r#"{
                "format":"filament.provider-config/v1",
                "providers":[{"path":"plugin","arguments":["arg"]}],
                "linked_smt":{"cvc5_path":"solvers/cvc5","z3_path":"z3"}
            }"#,
        )
        .expect("write provider configuration");
        let config = load(&path, Operation::Analyze).expect("linked solver selection");
        assert_eq!(
            config.linked_smt,
            Some(LinkedSmtConfig {
                cvc5_path: directory.path().join("solvers/cvc5"),
                z3_path: Some(directory.path().join("z3")),
            }),
        );
        assert_eq!(
            config.providers,
            [ProviderEntry {
                path: plugin,
                arguments: vec!["arg".to_owned()],
            }],
        );
        for verb in [
            Operation::Execute,
            Operation::Generate,
            Operation::Monitor,
            Operation::Prove,
            Operation::Replay,
        ] {
            assert!(matches!(
                load(&path, verb),
                Err(ProviderConfigError::SolverSelectionUnavailable { .. })
            ));
        }
    }

    #[trace("FR-006-AC-24", "FSpec-FR-561-AC-2")]
    #[test]
    fn linked_smt_config_reports_the_invalid_member() {
        let directory = tempfile::tempdir().expect("create isolated config directory");
        let path = directory.path().join("config.json");
        for (selection, member) in [
            ("null", "linked_smt"),
            (r#"["cvc5","z3"]"#, "linked_smt"),
            ("{}", "cvc5_path"),
            (r#"{"cvc5_path":null}"#, "cvc5_path"),
            (r#"{"cvc5_path":3}"#, "cvc5_path"),
            (r#"{"cvc5_path":"\t "}"#, "cvc5_path"),
            (r#"{"cvc5_path":"p","z3_path":null}"#, "z3_path"),
            (r#"{"cvc5_path":"p","z3_path":3}"#, "z3_path"),
            (r#"{"cvc5_path":"p","z3_path":" "}"#, "z3_path"),
            (r#"{"cvc5_path":"p","deadline_ms":1}"#, "deadline_ms"),
            (r#"{"cvc5_path":"p","cvc5_path":"q"}"#, "cvc5_path"),
        ] {
            fs::write(
                &path,
                format!(r#"{{"format":"{FORMAT}","providers":[],"linked_smt":{selection}}}"#),
            )
            .expect("write provider configuration");
            let error = load(&path, Operation::Analyze)
                .expect_err("invalid linked SMT configuration refuses")
                .to_string();
            assert!(error.contains(&path.display().to_string()), "{error}");
            assert!(error.contains(member), "{selection}: {error}");
        }
        fs::write(
            &path,
            format!(r#"{{"format":"{FORMAT}","providers":[],"linked_smt":{{"cvc5_path":"p"}}}}"#),
        )
        .expect("write provider configuration without Z3");
        let config = load(&path, Operation::Analyze).expect("admit optional Z3 absence");
        assert_eq!(
            config.linked_smt,
            Some(LinkedSmtConfig {
                cvc5_path: directory.path().join("p"),
                z3_path: None,
            }),
        );
    }

    #[trace("FR-006-AC-24", "FSpec-FR-561-AC-2")]
    #[test]
    fn provider_config_rejects_positional_objects_and_retains_member_errors() {
        let directory = tempfile::tempdir().expect("create isolated config directory");
        let path = directory.path().join("config.json");
        for (document, expected) in [
            (
                r#"["filament.provider-config/v1",[]]"#,
                "configuration object",
            ),
            (
                r#"{"format":"filament.provider-config/v1","providers":[["plugin",[]]]}"#,
                "providers[0]",
            ),
            (
                r#"{"format":"filament.provider-config/v1","providers":[],"providers":[]}"#,
                "duplicate field `providers`",
            ),
            (
                r#"{"format":"filament.provider-config/v1","providers":[{"path":"plugin","path":"other"}]}"#,
                "duplicate field `path`",
            ),
            (
                r#"{"format":"filament.provider-config/v1","providers":[{"path":"plugin","extra":true}]}"#,
                "unknown field `extra`",
            ),
        ] {
            fs::write(&path, document).expect("write malformed provider configuration");
            let error = load(&path, Operation::Analyze)
                .expect_err("refuse the malformed provider configuration")
                .to_string();
            assert!(error.contains(&path.display().to_string()), "{error}");
            assert!(error.contains(expected), "{document}: {error}");
        }
    }

    fn take_limits(values: &[&str]) -> Result<ProviderArguments, OptionRefusal> {
        let mut arguments = ProviderArguments::default();
        let argv = values
            .iter()
            .flat_map(|value| {
                [
                    OsString::from(options::PROVIDER_LIMIT),
                    OsString::from(value),
                ]
            })
            .collect::<Vec<_>>();
        let entry = options::entry("analyze").expect("analyze has an option table entry");
        let Ok(options::Scan::Options(scanned)) = options::scan(entry, &argv) else {
            panic!("provider limits scan");
        };
        arguments.take_all(&scanned)?;
        Ok(arguments)
    }

    /// Trace: FR-006-AC-8, FR-006-AC-28; FSL FR-287's defaults and names.
    #[test]
    fn provider_limits_default_to_fr287_and_set_each_named_limit() {
        let defaults = take_limits(&[]).expect("no limit given");
        assert!(!defaults.given());
        assert_eq!(defaults.limits.max_frame_bytes, 67_108_864);
        assert_eq!(defaults.limits.max_total_bytes, 1_073_741_824);
        assert_eq!(defaults.limits.deadline_ms, 600_000);
        assert_eq!(defaults.limits.grace_ms, 5_000);
        assert_eq!(defaults.limits.max_stderr_bytes, 1_048_576);
        assert_eq!(defaults.limits.max_memory_bytes, 4_294_967_296);
        assert_eq!(defaults.limits.max_cpu_ms, 600_000);
        let set = take_limits(&["deadline_ms=250", "max_frame_bytes=1048576"]).expect("valid");
        assert!(set.given());
        assert_eq!(set.limits.deadline_ms, 250);
        assert_eq!(set.limits.max_frame_bytes, 1_048_576);
        assert_eq!(set.limits.grace_ms, 5_000);
    }

    /// Explicitly requested memory remains distinct from a default.
    #[trace("FR-013-AC-18")]
    #[test]
    fn provider_memory_limit_presence_survives_an_explicit_default_value() {
        let defaults = take_limits(&[]).expect("default limits");
        assert!(!defaults.memory_limit_requested());
        let unrelated = take_limits(&["max_cpu_ms=1"]).expect("CPU limit");
        assert!(!unrelated.memory_limit_requested());
        for memory in ["max_memory_bytes=4294967296", "max_memory_bytes=67108864"] {
            let supplied = take_limits(&[memory]).expect("explicit memory limit");
            assert!(supplied.memory_limit_requested(), "{memory}");
        }
    }

    /// Trace: FR-006-AC-29; each malformed limit refuses naming the option and argument.
    #[test]
    fn provider_limits_refuse_malformed_unknown_and_repeated_arguments() {
        for refused in [
            &["max_frames=4"][..],
            &["deadline_ms"],
            &["deadline_ms=0"],
            &["deadline_ms=10s"],
            &["deadline_ms=010"],
            &["deadline_ms=-5"],
            &["deadline_ms="],
            &["max_total_bytes=9007199254740992"],
            &["deadline_ms=5", "deadline_ms=5"],
        ] {
            let error = take_limits(refused).expect_err("the limit is refused");
            assert!(
                matches!(error, OptionRefusal::Quiet(_)),
                "{refused:?} is a limit refusal: {error:?}"
            );
            let (OptionRefusal::Quiet(message) | OptionRefusal::Usage(message)) = error;
            assert!(message.contains("--provider-limit"), "{message}");
            assert!(
                message.contains(refused[refused.len() - 1]),
                "{message} names the argument"
            );
        }
        let accepted = take_limits(&["max_total_bytes=9007199254740991"]).expect("the maximum");
        assert_eq!(accepted.limits.max_total_bytes, ProviderLimits::MAX_VALUE);
    }

    #[test]
    fn provider_paths_are_resolved_from_the_config_file_directory() {
        let directory = tempfile::tempdir().expect("create isolated config directory");
        let path = directory.path().join("providers.json");
        fs::create_dir(directory.path().join("bin")).expect("create plugin directory");
        fs::write(directory.path().join("bin/provider"), b"").expect("write plugin");
        fs::write(
            &path,
            r#"{"format":"filament.provider-config/v1","providers":[{"path":"bin/provider"}]}"#,
        )
        .expect("write config");
        let config = load(&path, Operation::Analyze).expect("load config");
        assert_eq!(
            config.providers[0].path,
            directory.path().join("bin/provider")
        );
    }
}
