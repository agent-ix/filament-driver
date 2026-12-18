// SPDX-License-Identifier: AGPL-3.0-or-later
//! Transport admission for retained frame replay; semantic selection belongs to Codegen.

use std::borrow::Cow;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use filament_exact::{Cancel, CancelCause};
use fsl_foundation::unique_json::{self, Deep, UniqueJsonError};
use ix_trace_rs::implements;

/// The sole retained-frame document type admitted by the Driver.
pub(crate) const FRAME_REPLAY_FORMAT: &str = "native-frame-replay/2";
/// The accounting definition fixed by FR-336's retained-frame transport.
pub(crate) const FRAME_ACCOUNTING_IDENTITY: &str = "filament.value.accounting/v2";
const CHECKED_PACKAGE_FORMAT: &str = "filament.checked-package/v3";

#[path = "frame_replay/decode.rs"]
pub(crate) mod decode;

#[cfg(test)]
#[path = "frame_replay/persist.rs"]
pub(crate) mod persist;

/// A refusal before any retained-frame dispatch or native format classification.
#[derive(Debug, thiserror::Error)]
pub(crate) enum IntakeError {
    #[error("could not read replay request: {0}")]
    Read(#[from] io::Error),
    #[error("replay request exceeds its {limit} byte ceiling")]
    Bytes { limit: usize },
    #[error("replay request intake was cancelled: {0:?}")]
    Cancelled(CancelCause),
    #[error("the replay cancellation handle reported no cancellation cause")]
    CancellationCauseMissing,
    #[error("invalid replay request JSON: {0}")]
    Json(#[from] UniqueJsonError),
    #[error("invalid retained frame replay at {pointer}: {message}")]
    Shape { pointer: String, message: String },
    #[error("the published retained frame schema is unavailable: {0}")]
    Schema(String),
    #[error(transparent)]
    Request(#[from] fsl_command::replay_request::RequestDefect),
    #[error("replay byte provision path must remain within the request folder: {0}")]
    Path(String),
    #[error("invalid replay node at {pointer}: {source}")]
    Node {
        pointer: String,
        #[source]
        source: fsl_package_base::wire_id::WireGraphError,
    },
    #[error(transparent)]
    Leaf(#[from] fsl_command::replay_request::ReplayLeafReadError),
    #[error("invalid retained witness transcript: {0}")]
    Transcript(#[from] fsl_replay_base::witness::MalformedTranscript),
    #[error(transparent)]
    Graph(#[from] fsl_package_base::wire_id::WireGraphError),
    #[error("{0} at /envelope")]
    EnvelopeBound(fsl_replay::BoundExceeded),
}

/// One duplicate-admitted document and its original lexical bytes.
pub(crate) struct RawDocument {
    bytes: Vec<u8>,
    tree: Deep,
}

impl RawDocument {
    /// Inspect a member only after the complete raw document was admitted.
    pub(crate) fn value(&self) -> &serde_json::Value {
        &self.tree
    }

    /// Decode a borrowed transport without rewriting the retained package bytes.
    #[implements("FR-026-AC-5")]
    pub(crate) fn decode<'a, T: serde::Deserialize<'a>>(&'a self) -> serde_json::Result<T> {
        serde_json::from_slice(&self.bytes)
    }

    /// Borrow the closed transport without normalizing either retained member.
    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    pub(crate) fn frame(&self, cancel: &Cancel) -> Result<FrameTransport<'_>, IntakeError> {
        validate(self, cancel)?;
        self.decode().map_err(|error| IntakeError::Shape {
            pointer: String::new(),
            message: error.to_string(),
        })
    }
}

/// The single transport owner used by both persistence and strict intake.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrameTransport<
    'a,
    R = &'a serde_json::value::RawValue,
    E = &'a serde_json::value::RawValue,
> {
    #[serde(borrow)]
    pub(crate) format: Cow<'a, str>,
    #[serde(borrow)]
    pub(crate) accounting_identity: Cow<'a, str>,
    pub(crate) request: R,
    pub(crate) envelope: E,
}

/// Borrowed packet fields after the complete closed schema has admitted them.
/// Required RawValue fields preserve the distinction between missing and null.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PacketFields<'a> {
    #[serde(borrow)]
    pub(crate) obligation_identity: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) occurrence_key: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) clause_node: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) replay_target: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) profile_selections: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) run_limits: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) declared_domains: &'a serde_json::value::RawValue,
    pub(crate) backend: String,
    #[serde(borrow)]
    pub(crate) trace_position: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) source: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    pub(crate) family_payload: &'a serde_json::value::RawValue,
}

impl FrameTransport<'_> {
    /// Bind E's original corpus leaves against R's proved graph, never R's values.
    #[implements(
        "FR-026-AC-6",
        "FR-026-AC-7",
        "FSpec-FR-336-AC-24",
        "FSpec-FR-336-AC-27"
    )]
    pub(crate) fn packet(
        &self,
        graph: &fsl_package_base::wire_id::WireGraph,
        limits: fsl_replay::ReplayLimits,
        cancel: &Cancel,
    ) -> Result<
        fsl_replay_base::witness::WitnessPacket<fsl_replay_base::witness::FrameCounterexample>,
        IntakeError,
    > {
        use fsl_replay_base::witness::WitnessPacket;

        poll(cancel)?;
        fsl_replay::BoundExceeded::check(self.envelope.get().len(), limits)
            .map_err(IntakeError::EnvelopeBound)?;
        let fields = self.packet_fields()?;
        let context = decode::ReadContext { graph, cancel };
        let value = |raw: &serde_json::value::RawValue, pointer: &str| {
            serde_json::from_str::<serde_json::Value>(raw.get()).map_err(|error| {
                IntakeError::Shape {
                    pointer: pointer.to_owned(),
                    message: error.to_string(),
                }
            })
        };
        let domains: Vec<&serde_json::value::RawValue> =
            serde_json::from_str(fields.declared_domains.get()).map_err(|error| {
                IntakeError::Shape {
                    pointer: "/envelope/declared_domains".to_owned(),
                    message: error.to_string(),
                }
            })?;
        let mut declared_domains = Vec::with_capacity(domains.len());
        for (index, raw) in domains.iter().enumerate() {
            poll(cancel)?;
            declared_domains.push(fsl_command::replay_request::read_corpus_declared_domain(
                raw.get().as_bytes(),
                &format!("/envelope/declared_domains/{index}"),
                graph,
                limits,
                cancel,
            )?);
        }
        let trace = value(fields.trace_position, "/envelope/trace_position")?;
        if !trace.is_null() {
            return Err(IntakeError::Shape {
                pointer: "/envelope/trace_position".to_owned(),
                message: "frame trace position must be explicit null".to_owned(),
            });
        }
        let packet = WitnessPacket {
            obligation_identity: Some(context.identity(
                &value(fields.obligation_identity, "/envelope/obligation_identity")?,
                "/envelope/obligation_identity",
            )?),
            occurrence_key: Some(context.occurrence(
                &value(fields.occurrence_key, "/envelope/occurrence_key")?,
                "/envelope/occurrence_key",
            )?),
            clause_node: Some(context.key(
                &value(fields.clause_node, "/envelope/clause_node")?,
                "/envelope/clause_node",
            )?),
            replay_target: decode::target(
                &value(fields.replay_target, "/envelope/replay_target")?,
                "/envelope/replay_target",
            )?,
            profile_selections: Some(decode::profiles(
                &value(fields.profile_selections, "/envelope/profile_selections")?,
                "/envelope/profile_selections",
                cancel,
            )?),
            run_limits: Some(decode::scalars(
                &value(fields.run_limits, "/envelope/run_limits")?,
                "/envelope/run_limits",
            )?),
            declared_domains: Some(declared_domains),
            backend: Some(fields.backend),
            trace_position: Some(None),
            source: Some(packet_source(fields.source, &context, limits)?),
            family_payload: Some(context.payload(
                &value(fields.family_payload, "/envelope/family_payload")?,
                "/envelope/family_payload",
            )?),
        };
        poll(cancel)?;
        Ok(packet)
    }

    /// Borrow all required E members without supplying omission defaults.
    #[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    pub(crate) fn packet_fields(&self) -> Result<PacketFields<'_>, IntakeError> {
        serde_json::from_str(self.envelope.get()).map_err(|error| IntakeError::Shape {
            pointer: "/envelope".to_owned(),
            message: error.to_string(),
        })
    }

    /// Read R using its original owner and preserve its requested accounting.
    #[implements("FR-026-AC-5", "FR-026-AC-7", "FSpec-FR-336-AC-26")]
    pub(crate) fn request(
        &self,
        directory: &Path,
        package_bytes: u64,
        dependent_bytes: usize,
        cancel: &Cancel,
    ) -> Result<fsl_replay::ReplayRequestWire, IntakeError> {
        poll(cancel)?;
        let root = directory.canonicalize()?;
        let mut remaining = dependent_bytes;
        let mut wire = fsl_command::replay_request::read(
            self.request.get().as_bytes(),
            package_bytes,
            |path, _pointer| {
                poll(cancel)?;
                let resolved = provision_path(&root, path)?;
                poll(cancel)?;
                let bytes = read_bytes(std::fs::File::open(resolved)?, remaining, cancel)?;
                remaining = remaining.saturating_sub(bytes.len());
                Ok::<_, IntakeError>(bytes)
            },
            Vec::new(),
        )?;
        // Frame sources and observation documents have different native channels.
        // Keep original bytes in both channels where the wire carrier requires
        // it; the FSL preparation owner admits identities and selected models.
        for (_, _, bytes) in &wire.byte_provision {
            poll(cancel)?;
            if document_row(bytes, cancel)? {
                wire.documents.push(bytes.clone());
            }
        }
        poll(cancel)?;
        Ok(wire)
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PacketSource<'a> {
    Witness {
        transcript: String,
    },
    Input {
        #[serde(borrow)]
        assignments: Vec<PacketAssignment<'a>>,
    },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PacketAssignment<'a> {
    #[serde(borrow)]
    parameter: &'a serde_json::value::RawValue,
    #[serde(borrow)]
    value: &'a serde_json::value::RawValue,
}

#[implements(
    "FR-026-AC-6",
    "FR-026-AC-7",
    "FSpec-FR-336-AC-24",
    "FSpec-FR-336-AC-27"
)]
fn packet_source(
    raw: &serde_json::value::RawValue,
    context: &decode::ReadContext<'_>,
    limits: fsl_replay::ReplayLimits,
) -> Result<fsl_replay_base::witness::EnvelopeSource, IntakeError> {
    use fsl_replay::{CanonicalAssignment, Witness};
    use fsl_replay_base::witness::EnvelopeSource;

    poll(context.cancel)?;
    let source: PacketSource<'_> =
        serde_json::from_str(raw.get()).map_err(|error| IntakeError::Shape {
            pointer: "/envelope/source".to_owned(),
            message: error.to_string(),
        })?;
    let source = match source {
        PacketSource::Witness { transcript } => {
            EnvelopeSource::Witness(Witness::parse(transcript)?)
        }
        PacketSource::Input { assignments } => {
            let mut admitted = Vec::with_capacity(assignments.len());
            for (index, assignment) in assignments.into_iter().enumerate() {
                poll(context.cancel)?;
                let pointer = format!("/envelope/source/assignments/{index}");
                let parameter =
                    serde_json::from_str(assignment.parameter.get()).map_err(|error| {
                        IntakeError::Shape {
                            pointer: format!("{pointer}/parameter"),
                            message: error.to_string(),
                        }
                    })?;
                admitted.push(CanonicalAssignment {
                    parameter: context.key(&parameter, &format!("{pointer}/parameter"))?,
                    value: fsl_command::replay_request::read_corpus_witness_value(
                        assignment.value.get().as_bytes(),
                        &format!("{pointer}/value"),
                        context.graph,
                        limits,
                        context.cancel,
                    )?,
                });
            }
            EnvelopeSource::Input(admitted)
        }
    };
    poll(context.cancel)?;
    Ok(source)
}

#[implements("FR-026-AC-5", "FSpec-FR-336-AC-26")]
fn document_row(bytes: &[u8], cancel: &Cancel) -> Result<bool, IntakeError> {
    use std::collections::BTreeMap;

    use fsl_semantics_model::model::observation::{document_format, document_reference};

    poll(cancel)?;
    if document_format(bytes).is_some() || document_reference(bytes).is_some() {
        poll(cancel)?;
        return Ok(true);
    }
    // Recognize the neutral FCD document envelope only. Do not construct a
    // ModelPackageInput or validate an unselected model's semantic body here.
    // Only names are inspected. RawValue leaves every original member/body
    // untouched, including duplicates for the native owner's own refusal.
    let names: Result<BTreeMap<String, &serde_json::value::RawValue>, _> =
        serde_json::from_slice(bytes);
    let recognized = names.is_ok_and(|names| {
        (names.contains_key("contractVersion")
            && names.contains_key("package")
            && names.contains_key("constructs"))
            || (names.contains_key("format") && names.contains_key("identity"))
    });
    poll(cancel)?;
    Ok(recognized)
}

#[implements("FR-026-AC-6")]
fn provision_path(root: &Path, path: &str) -> Result<PathBuf, IntakeError> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(IntakeError::Path(path.to_owned()));
    }
    let resolved = root.join(relative).canonicalize()?;
    if !resolved.starts_with(root) {
        return Err(IntakeError::Path(path.to_owned()));
    }
    Ok(resolved)
}

/// Validate the exact published closed transport after raw duplicate admission.
#[implements("FR-026-AC-6", "FR-026-AC-9", "FSpec-FR-336-AC-24")]
pub(crate) fn validate(document: &RawDocument, cancel: &Cancel) -> Result<(), IntakeError> {
    poll(cancel)?;
    validate_binding(document.value())?;
    poll(cancel)?;
    static SCHEMA: OnceLock<Result<jsonschema::Validator, String>> = OnceLock::new();
    let schema = SCHEMA
        .get_or_init(frame_schema)
        .as_ref()
        .map_err(|error| IntakeError::Schema(error.clone()))?;
    if let Some(error) = schema.iter_errors(document.value()).next() {
        return Err(IntakeError::Shape {
            pointer: error.instance_path().to_string(),
            message: error.to_string(),
        });
    }
    poll(cancel)
}

/// Check each identity and scalar limit before the request's provisions may
/// be opened. The full schema also closes the two objects; decoding here
/// checks the decimal-string domain and supplies the exact failed member.
#[implements("FR-026-AC-9", "FSpec-FR-336-AC-24")]
fn validate_binding(value: &serde_json::Value) -> Result<(), IntakeError> {
    use decode::{member, scalars, text};

    let fixed_member = |object, name, pointer, expected| {
        let actual = text(member(object, name, pointer)?, &format!("{pointer}/{name}"))?;
        if actual == expected {
            Ok(())
        } else {
            Err(IntakeError::Shape {
                pointer: format!("{pointer}/{name}"),
                message: format!("expected {expected}, found {actual}"),
            })
        }
    };
    fixed_member(value, "format", "", FRAME_REPLAY_FORMAT)?;
    fixed_member(value, "accounting_identity", "", FRAME_ACCOUNTING_IDENTITY)?;
    let request = member(value, "request", "")?;
    fixed_member(
        request,
        "accounting_policy",
        "/request",
        FRAME_ACCOUNTING_IDENTITY,
    )?;
    let package = member(request, "package", "/request")?;
    fixed_member(
        package,
        "contract_version",
        "/request/package",
        CHECKED_PACKAGE_FORMAT,
    )?;
    fixed_member(
        package,
        "accounting_policy",
        "/request/package",
        FRAME_ACCOUNTING_IDENTITY,
    )?;
    let envelope = member(value, "envelope", "")?;
    scalars(
        member(request, "accounting_limits", "/request")?,
        "/request/accounting_limits",
    )?;
    scalars(
        member(envelope, "run_limits", "/envelope")?,
        "/envelope/run_limits",
    )?;
    Ok(())
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
fn frame_schema() -> Result<jsonschema::Validator, String> {
    schema_for("FrameReplayRequest")
}

#[implements("FR-026-AC-6", "FSpec-FR-336-AC-24")]
fn schema_for(definition: &'static str) -> Result<jsonschema::Validator, String> {
    let published = |path: &str| {
        let bytes = filament_specification::published_file(path)
            .ok_or_else(|| format!("missing published file {path}"))?;
        serde_json::from_slice::<serde_json::Value>(bytes).map_err(|error| error.to_string())
    };
    let corpus = published("proposals/conformance-corpus-v1/schema.json")?;
    let package = published("proposals/checked-package-v2/schema.json")?;
    let registry = jsonschema::Registry::new()
        .add("urn:filament:checked-package:v3", package)
        .map_err(|error| error.to_string())?
        .prepare()
        .map_err(|error| error.to_string())?;
    let schema = serde_json::json!({
        "$schema": corpus["$schema"],
        "$defs": corpus["$defs"],
        "$ref": format!("#/$defs/{definition}")
    });
    jsonschema::options()
        .with_registry(&registry)
        .build(&schema)
        .map_err(|error| error.to_string())
}

/// Admit raw bytes before looking up `format`, retaining the owner's deep JSON tree.
#[implements(
    "FR-026-AC-6",
    "FR-026-AC-7",
    "FSpec-FR-336-AC-24",
    "FSpec-FR-336-AC-27"
)]
pub(crate) fn read(path: &Path, limit: usize, cancel: &Cancel) -> Result<RawDocument, IntakeError> {
    poll(cancel)?;
    read_from(std::fs::File::open(path)?, limit, cancel)
}

#[implements("FR-026-AC-7", "FSpec-FR-336-AC-27")]
fn poll(cancel: &Cancel) -> Result<(), IntakeError> {
    if cancel.poll() {
        Err(match cancel.cause() {
            Some(cause) => IntakeError::Cancelled(cause),
            None => IntakeError::CancellationCauseMissing,
        })
    } else {
        Ok(())
    }
}

#[implements(
    "FR-026-AC-6",
    "FR-026-AC-7",
    "FSpec-FR-336-AC-24",
    "FSpec-FR-336-AC-27"
)]
fn read_from(reader: impl Read, limit: usize, cancel: &Cancel) -> Result<RawDocument, IntakeError> {
    let bytes = read_bytes(reader, limit, cancel)?;
    // This shared reader rejects duplicates throughout the document and owns
    // iterative parsing/release; no Value conversion precedes that admission.
    let tree = unique_json::read(&bytes)?;
    poll(cancel)?;
    Ok(RawDocument { bytes, tree })
}

#[implements("FR-026-AC-7", "FSpec-FR-336-AC-27")]
fn read_bytes(
    mut reader: impl Read,
    limit: usize,
    cancel: &Cancel,
) -> Result<Vec<u8>, IntakeError> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        poll(cancel)?;
        // Read no more than one sentinel byte beyond the caller's ceiling.
        let available = limit.saturating_sub(bytes.len()).saturating_add(1);
        let capacity = available.min(buffer.len());
        let received = reader.read(&mut buffer[..capacity]);
        poll(cancel)?;
        let count = match received {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(IntakeError::Read(error)),
        };
        if count == 0 {
            break;
        }
        if count > limit.saturating_sub(bytes.len()) {
            return Err(IntakeError::Bytes { limit });
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ix_trace_rs::trace;

    use super::*;

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn repeated_format_is_refused_in_both_lexical_orders_before_classification() {
        for bytes in [
            br#"{"format":"native-frame-replay/2","format":"native-replay/2"}"#.as_slice(),
            br#"{"format":"native-replay/2","format":"native-frame-replay/2"}"#.as_slice(),
            br#"{"format":"native-frame-replay/2","request":{"x":{"a":1,"a":2}}}"#.as_slice(),
        ] {
            let result = read_from(Cursor::new(bytes), bytes.len(), &Cancel::new());
            assert!(matches!(
                result,
                Err(IntakeError::Json(UniqueJsonError::Duplicate { .. }))
            ));
        }
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-27")]
    fn raw_bytes_accept_exact_ceiling_and_refuse_one_short_before_json() {
        let bytes = br#"{"format":"native-frame-replay/2"}"#;
        let admitted = read_from(Cursor::new(bytes), bytes.len(), &Cancel::new())
            .expect("exactly admitted JSON");
        assert_eq!(admitted.value()["format"], FRAME_REPLAY_FORMAT);
        assert!(matches!(
            read_from(Cursor::new(bytes), bytes.len() - 1, &Cancel::new()),
            Err(IntakeError::Bytes { limit }) if limit == bytes.len() - 1
        ));
    }

    #[test]
    #[trace("FR-026-AC-6")]
    fn provision_paths_stay_within_the_request_directory() {
        let directory = tempfile::tempdir().expect("request directory");
        let root = directory.path().canonicalize().expect("canonical root");
        std::fs::create_dir(root.join("inputs")).expect("provision directory");
        let provision = root.join("inputs/model.json");
        std::fs::write(&provision, b"original provision").expect("original bytes");
        assert_eq!(
            provision_path(&root, "./inputs/model.json").expect("request-relative provision"),
            provision
        );
        for rejected in ["", "../model.json", "inputs/../model.json"] {
            assert!(matches!(
                provision_path(&root, rejected),
                Err(IntakeError::Path(path)) if path == rejected
            ));
        }
        let absolute = provision.to_str().expect("test path is UTF-8");
        assert!(matches!(
            provision_path(&root, absolute),
            Err(IntakeError::Path(path)) if path == absolute
        ));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().expect("outside request directory");
            let external = outside.path().join("model.json");
            std::fs::write(&external, b"outside provision").expect("outside bytes");
            std::os::unix::fs::symlink(external, root.join("external.json"))
                .expect("escaped provision symlink");
            assert!(matches!(
                provision_path(&root, "external.json"),
                Err(IntakeError::Path(path)) if path == "external.json"
            ));
        }
    }

    #[test]
    #[trace("FR-026-AC-6", "FR-026-AC-7", "FSpec-FR-336-AC-27")]
    fn packet_original_byte_bound_and_cancel_precede_structural_decoding() {
        let admitted = read_from(
            Cursor::new(br#"{"format":"native-frame-replay/2","accounting_identity":"filament.value.accounting/v2","request":{},"envelope":{}}"#),
            256,
            &Cancel::new(),
        )
        .unwrap();
        let transport: FrameTransport<'_> = admitted.decode().unwrap();
        let node = filament_exact::NodeKey::new(
            "codec",
            vec![filament_exact::PathSegment::Text("node".to_owned())],
            0,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = fsl_package_base::wire_id::WireGraph::new([&id]).unwrap();
        let limits = fsl_replay::ReplayLimits::default().with_input_bytes(1);
        assert!(matches!(transport.packet(&graph, limits, &Cancel::new()),
            Err(IntakeError::EnvelopeBound(bound)) if bound.bound == 1 && bound.actual == 2));
        assert!(
            matches!(transport.packet(&graph, limits.with_input_bytes(2), &Cancel::new()),
            Err(IntakeError::Shape { pointer, .. }) if pointer == "/envelope")
        );
        let stopped = Cancel::new();
        stopped.cancel(CancelCause::Deadline);
        assert!(matches!(
            transport.packet(&graph, limits, &stopped),
            Err(IntakeError::Cancelled(CancelCause::Deadline))
        ));
    }

    #[test]
    #[trace("FR-026-AC-5", "FSpec-FR-336-AC-24")]
    fn admitted_transport_keeps_original_package_and_request_lexemes() {
        let bytes = br#"{
          "format": "native-frame-replay/2",
          "accounting_identity": "filament.value.accounting/v2",
          "request": { "package" : { "node" : 123 }, "accounting_limits": {} },
          "envelope": {}
        }"#;
        let admitted = read_from(Cursor::new(bytes), bytes.len(), &Cancel::new())
            .expect("raw structural JSON admits without semantic dispatch");
        let transport: FrameTransport<'_> = admitted.decode().expect("borrow original members");
        assert_eq!(transport.accounting_identity, FRAME_ACCOUNTING_IDENTITY);
        assert_eq!(
            transport.request.get(),
            r#"{ "package" : { "node" : 123 }, "accounting_limits": {} }"#
        );
        assert_eq!(transport.envelope.get(), "{}");
    }

    fn frame_binding_fixture() -> serde_json::Value {
        let limits = serde_json::json!({
            "integer_bits": "64", "decimal_digits": "20", "scale_expansion": "32",
            "text_input_bytes": "128", "text_scalars": "64", "normalized_scalars": "64",
            "unit_edges": "32", "value_occurrences": "64", "work_units": "77",
            "result_units": "128", "projection_bytes": "256"
        });
        serde_json::json!({
            "format": FRAME_REPLAY_FORMAT,
            "accounting_identity": FRAME_ACCOUNTING_IDENTITY,
            "request": {
                "accounting_policy": FRAME_ACCOUNTING_IDENTITY,
                "package": {
                    "contract_version": CHECKED_PACKAGE_FORMAT,
                    "accounting_policy": FRAME_ACCOUNTING_IDENTITY,
                },
                "accounting_limits": limits.clone(),
                "byte_provision": [{"bytes_path": "missing-input-must-not-be-read.json"}],
            },
            "envelope": {"run_limits": limits},
        })
    }

    #[test]
    #[trace("FR-026-AC-9", "FSpec-FR-336-AC-24")]
    fn frame_binding_refuses_invalid_formats_identities_and_limits_before_provision() {
        use serde_json::json;

        let fixture = frame_binding_fixture();
        validate_binding(&fixture).expect("both complete limit objects and fixed identities admit");
        for (pointer, replacement) in [
            ("/format", Some(json!("native-frame-replay/1"))),
            ("/accounting_identity", None),
            ("/accounting_identity", Some(json!(17))),
            (
                "/accounting_identity",
                Some(json!("filament.value.accounting/v1")),
            ),
            ("/request/accounting_policy", None),
            ("/request/accounting_policy", Some(json!(17))),
            (
                "/request/accounting_policy",
                Some(json!("filament.value.accounting/v1")),
            ),
            (
                "/request/package/contract_version",
                Some(json!("filament.checked-package/v2")),
            ),
            ("/request/package/accounting_policy", None),
            (
                "/request/package/accounting_policy",
                Some(json!("filament.value.accounting/v99")),
            ),
            ("/request/accounting_limits/work_units", None),
            (
                "/request/accounting_limits/projection_bytes",
                Some(json!("18446744073709551616")),
            ),
            ("/envelope/run_limits/projection_bytes", None),
            ("/envelope/run_limits/work_units", Some(json!(77))),
            ("/envelope/run_limits/work_units", Some(json!("077"))),
        ] {
            let mut invalid = fixture.clone();
            if let Some(replacement) = replacement {
                *invalid
                    .pointer_mut(pointer)
                    .expect("existing fixture member") = replacement;
            } else {
                let (parent, member) = pointer.rsplit_once('/').expect("member pointer");
                invalid
                    .pointer_mut(parent)
                    .expect("fixture object")
                    .as_object_mut()
                    .expect("member's object")
                    .remove(member)
                    .unwrap();
            }
            let bytes = serde_json::to_vec(&invalid).unwrap();
            let raw = read_from(Cursor::new(&bytes), bytes.len(), &Cancel::new()).unwrap();
            assert!(
                matches!(
                    raw.frame(&Cancel::new()),
                    Err(IntakeError::Shape { pointer: actual, .. }) if actual == pointer
                ),
                "invalid member {pointer} must refuse before provision or schema admission"
            );
        }
    }

    #[test]
    #[trace("FR-026-AC-9", "FSpec-FR-336-AC-24")]
    fn frame_binding_keeps_both_original_scalar_limit_objects() {
        let mut fixture = frame_binding_fixture();
        fixture["envelope"]["run_limits"]["work_units"] = serde_json::json!("91");
        validate_binding(&fixture).expect("shape admission does not compare admitted numbers");
        let bytes = serde_json::to_vec(&fixture).unwrap();
        let raw = read_from(Cursor::new(&bytes), bytes.len(), &Cancel::new()).unwrap();
        let transport: FrameTransport<'_> = raw.decode().unwrap();
        let request: serde_json::Value = serde_json::from_str(transport.request.get()).unwrap();
        let packet: serde_json::Value = serde_json::from_str(transport.envelope.get()).unwrap();
        assert_eq!(
            request["accounting_limits"],
            fixture["request"]["accounting_limits"]
        );
        assert_eq!(packet["run_limits"], fixture["envelope"]["run_limits"]);
        assert_ne!(request["accounting_limits"], packet["run_limits"]);
    }

    #[test]
    #[trace("FR-026-AC-6", "FSpec-FR-336-AC-24")]
    fn published_packet_requires_all_eleven_members_and_explicit_null_trace() {
        let bytes = filament_specification::published_file(
            "proposals/conformance-corpus-v1/fixtures/frame-replay-structural/packet.json",
        )
        .expect("the pinned standard publishes its structural packet control");
        let packet = unique_json::read(bytes).expect("published duplicate-free packet");
        let schema = schema_for("FrameWitnessPacket").expect("published packet schema compiles");
        assert!(schema.is_valid(&packet), "structural schema control only");
        let borrowed: PacketFields<'_> =
            serde_json::from_slice(bytes).expect("all packet fields exist");
        assert_eq!(borrowed.trace_position.get(), "null");
        let names = packet
            .as_object()
            .expect("packet object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 11);
        for name in names {
            let mut missing = packet.clone();
            missing
                .as_object_mut()
                .expect("packet object")
                .remove(&name);
            assert!(!schema.is_valid(&missing), "required packet member {name}");
        }
        let mut wrong_null = packet.clone();
        wrong_null["trace_position"] = serde_json::json!(0);
        assert!(!schema.is_valid(&wrong_null), "trace is explicitly null");
    }

    #[test]
    #[trace("FR-026-AC-5", "FSpec-FR-336-AC-26", "FSpec-FR-323-AC-26")]
    fn provision_recognition_retains_documents_without_admitting_model_bodies() {
        for path in [
            "model.semantic-ir.json",
            "invocation.json",
            "pre.json",
            "post.json",
        ] {
            let bytes = filament_specification::published_file(&format!(
                "proposals/conformance-corpus-v1/fixtures/frame-replay-structural/{path}"
            ))
            .expect("published structural document");
            assert!(document_row(bytes, &Cancel::new()).expect("read header"));
        }
        let not_admitted_model =
            br#"{"contractVersion":"2.0.0","package":null,"constructs":false}"#;
        assert!(document_row(not_admitted_model, &Cancel::new()).expect("retain for owner refusal"));
        assert!(document_row(
            br#"{"format":"filament.state.invocation/v1","identity":null}"#,
            &Cancel::new()
        )
        .expect("retain malformed recognized state for native admission"));
        assert!(!document_row(
            b"language \"ix:native\" edition \"1-draft\";",
            &Cancel::new()
        )
        .expect("native source remains in its source channel"));
        assert!(document_row(
            br#"{"contractVersion":"2.0.0","package":{},"constructs":[{"x":1,"x":2}]}"#,
            &Cancel::new()
        )
        .expect("native model owner retains the original duplicate-member refusal"));
    }

    #[test]
    #[trace("FR-026-AC-7", "FSpec-FR-336-AC-27")]
    fn cancellation_during_successful_read_precedes_json_admission() {
        struct CancellingReader<'a>(&'a Cancel);
        impl Read for CancellingReader<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0.cancel(filament_exact::CancelCause::Requested);
                buffer[0] = b'!';
                Ok(1)
            }
        }
        let cancel = Cancel::new();
        assert!(matches!(
            read_from(CancellingReader(&cancel), 1, &cancel),
            Err(IntakeError::Cancelled(CancelCause::Requested))
        ));
    }
}
