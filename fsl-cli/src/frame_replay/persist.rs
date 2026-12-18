// SPDX-License-Identifier: AGPL-3.0-or-later
//! Capture persistence through the same transport owner as fresh CLI intake.

use std::borrow::Cow;
use std::cell::RefCell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use filament_exact::{Cancel, CancelCause, NodeKey, ScalarLimits};
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_foundation::budget::{OutputAdmission, OutputAdmissionFailure};
use fsl_package_base::wire_id::{WireGraph, WireGraphError, WireIdError};
use fsl_replay::{CallerLimits, ReplayRequestWire};
use fsl_replay_base::identity::{DeclaredDomain, ProfileSelection};
use fsl_replay_base::result::ReplaySource;
use fsl_replay_base::target::{FrameOperation, ReplayTargetMembers};
use fsl_replay_base::witness::{ClaimedChange, EnvelopeSource, FrameCounterexample, WitnessPacket};
use fsl_semantics_model::model::observation::document_reference;
use ix_trace_rs::implements;
use serde::ser::{Error as _, SerializeMap, SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};

use super::{FrameTransport, FRAME_ACCOUNTING_IDENTITY, FRAME_REPLAY_FORMAT};

/// Failure before a complete retained capture is published.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PersistenceError {
    #[error("original frame producer is missing {0}")]
    Missing(&'static str),
    #[error("producer capture requires its original Witness frame source and target")]
    SourceFamily,
    #[error("capture output exceeded {bound} bytes at {actual} bytes")]
    OutputBytes { bound: u64, actual: u128 },
    #[error("capture output admission refused: {0:?}")]
    Admission(OutputAdmissionFailure),
    #[error("capture persistence cancelled: {0:?}")]
    Cancelled(CancelCause),
    #[error("capture cancellation has no original cause")]
    CancellationCauseMissing,
    #[error("capture provision repeats the label ({0}, {1})")]
    ProvisionLabel(String, String),
    #[error(transparent)]
    Graph(#[from] WireGraphError),
    #[error(transparent)]
    Node(#[from] WireIdError),
    #[error(transparent)]
    Encoding(#[from] serde_json::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Transport(#[from] super::IntakeError),
}

/// A complete publication; paths are returned only after the directory commit.
pub(crate) struct PersistedPair {
    pub(crate) directory: PathBuf,
    pub(crate) request: PathBuf,
    pub(crate) transport_bytes: u64,
    pub(crate) provision_bytes: u64,
    pub(crate) output_grant: u64,
}

struct Provision<'a> {
    authority: Cow<'a, str>,
    identity: Cow<'a, str>,
    bytes: &'a [u8],
    path: String,
}

/// Persist the actual producer pair by borrow, before its replay consumes it.
/// This capture entry accepts backend Witness data, not synthetic Input evidence.
#[implements("FR-026-AC-8", "FR-026-AC-9", "FSpec-FR-336-AC-24")]
pub(crate) fn persist_producer_pair(
    root: &Path,
    wire: &ReplayRequestWire,
    packet: &WitnessPacket<FrameCounterexample>,
    caller: &CallerLimits,
    output: &mut OutputAdmission,
    cancel: &Cancel,
) -> Result<PersistedPair, PersistenceError> {
    poll(cancel)?;
    for (field, present) in [
        ("obligation_identity", packet.obligation_identity.is_some()),
        ("occurrence_key", packet.occurrence_key.is_some()),
        ("clause_node", packet.clause_node.is_some()),
        ("profile_selections", packet.profile_selections.is_some()),
        ("run_limits", packet.run_limits.is_some()),
        ("declared_domains", packet.declared_domains.is_some()),
        ("backend", packet.backend.is_some()),
        ("trace_position", packet.trace_position.is_some()),
        ("source", packet.source.is_some()),
        ("family_payload", packet.family_payload.is_some()),
    ] {
        if !present {
            return Err(PersistenceError::Missing(field));
        }
    }
    if !matches!(&wire.source, ReplaySource::Witness(_))
        || !matches!(packet.source.as_ref(), Some(EnvelopeSource::Witness(_)))
    {
        return Err(PersistenceError::SourceFamily);
    }
    let rows = provisions(wire)?;
    let provision_bytes = rows
        .iter()
        .try_fold(0_u64, |total, row| {
            total.checked_add(u64::try_from(row.bytes.len()).unwrap_or(u64::MAX))
        })
        .ok_or(PersistenceError::OutputBytes {
            bound: output.output_limit(),
            actual: u128::MAX,
        })?;
    let available = output.output_limit().saturating_sub(output.output_bytes());
    if provision_bytes > available {
        return Err(PersistenceError::OutputBytes {
            bound: available,
            actual: u128::from(provision_bytes),
        });
    }
    let mut native = caller.spine.imports.native_join_budget();
    let graph = WireGraph::read_package_bytes_accounted(
        wire.package.bytes(),
        &mut native,
        caller.engines.model_check.identity,
        cancel,
    )?;
    let context = Context {
        graph: &graph,
        node_failure: RefCell::new(None),
    };
    let view = FrameTransport {
        format: FRAME_REPLAY_FORMAT.into(),
        accounting_identity: FRAME_ACCOUNTING_IDENTITY.into(),
        request: RequestView {
            wire,
            rows: &rows,
            context: &context,
        },
        envelope: PacketView {
            packet,
            context: &context,
        },
    };
    let transport_bytes = encode_to(
        io::sink(),
        &view,
        available - provision_bytes,
        output,
        cancel,
        &context,
    )?;
    let total =
        transport_bytes
            .checked_add(provision_bytes)
            .ok_or(PersistenceError::OutputBytes {
                bound: available,
                actual: u128::MAX,
            })?;
    output
        .admit_output_bytes(
            usize::try_from(total).map_err(|_| PersistenceError::OutputBytes {
                bound: available,
                actual: u128::from(total),
            })?,
        )
        .map_err(PersistenceError::Admission)?;
    poll(cancel)?;
    // Both directories are uniquely created and owned here. Replacing our own
    // empty reservation publishes all completed files in one rename.
    let published = tempfile::Builder::new()
        .prefix("retained-frame-")
        .tempdir_in(root)?;
    let staging = tempfile::Builder::new()
        .prefix(".retained-frame-staging-")
        .tempdir_in(root)?;
    std::fs::create_dir(staging.path().join("inputs"))?;
    for row in &rows {
        poll(cancel)?;
        output
            .admit_work(u64::try_from(row.bytes.len()).unwrap_or(u64::MAX))
            .map_err(PersistenceError::Admission)?;
        let mut file = std::fs::File::create(staging.path().join(&row.path))?;
        file.write_all(row.bytes)?;
        file.sync_all()?;
        poll(cancel)?;
    }
    let mut file = std::fs::File::create(staging.path().join("request.json"))?;
    let written = encode_to(&mut file, &view, transport_bytes, output, cancel, &context)?;
    file.sync_all()?;
    if written != transport_bytes {
        return Err(PersistenceError::OutputBytes {
            bound: transport_bytes,
            actual: u128::from(written),
        });
    }
    let admitted = super::read(
        &staging.path().join("request.json"),
        usize::try_from(transport_bytes).map_err(|_| PersistenceError::OutputBytes {
            bound: available,
            actual: u128::from(transport_bytes),
        })?,
        cancel,
    )?;
    admitted.frame(cancel)?;
    poll(cancel)?;
    std::fs::rename(staging.path(), published.path())?;
    let directory = published.keep();
    Ok(PersistedPair {
        request: directory.join("request.json"),
        directory,
        transport_bytes,
        provision_bytes,
        output_grant: output.output_limit(),
    })
}

#[implements("FR-026-AC-8")]
fn poll(cancel: &Cancel) -> Result<(), PersistenceError> {
    if cancel.poll() {
        return Err(match cancel.cause() {
            Some(cause) => PersistenceError::Cancelled(cause),
            None => PersistenceError::CancellationCauseMissing,
        });
    }
    Ok(())
}

#[implements("FR-026-AC-8")]
fn provisions(wire: &ReplayRequestWire) -> Result<Vec<Provision<'_>>, PersistenceError> {
    let mut rows = Vec::new();
    for (authority, identity, bytes) in &wire.byte_provision {
        if rows.iter().any(|row: &Provision<'_>| {
            row.authority == authority.as_str() && row.identity == identity.as_str()
        }) {
            return Err(PersistenceError::ProvisionLabel(
                authority.clone(),
                identity.clone(),
            ));
        }
        rows.push(Provision {
            authority: Cow::Borrowed(authority),
            identity: Cow::Borrowed(identity),
            bytes,
            path: format!("inputs/{}.bin", rows.len()),
        });
    }
    let original_rows = rows.len();
    for (index, bytes) in wire.documents.iter().enumerate() {
        if wire.documents[..index]
            .iter()
            .any(|previous| previous == bytes)
        {
            return Err(PersistenceError::ProvisionLabel(
                "duplicate-document".to_owned(),
                index.to_string(),
            ));
        }
        if rows[..original_rows]
            .iter()
            .any(|row| row.bytes == bytes.as_slice())
        {
            continue;
        }
        let (authority, identity) = match document_reference(bytes) {
            Some(reference) => (reference.authority, reference.identity),
            // These are codec-local storage labels. The model's only native
            // identity remains the unchanged package.identity inside its bytes.
            None => (
                "retained-frame-storage".to_owned(),
                format!("document-{index}"),
            ),
        };
        if rows
            .iter()
            .any(|row| row.authority == authority && row.identity == identity)
        {
            return Err(PersistenceError::ProvisionLabel(authority, identity));
        }
        rows.push(Provision {
            authority: Cow::Owned(authority),
            identity: Cow::Owned(identity),
            bytes,
            path: format!("inputs/{}.bin", rows.len()),
        });
    }
    Ok(rows)
}

struct LimitedWriter<'a, W> {
    inner: W,
    limit: u64,
    written: u64,
    output: &'a mut OutputAdmission,
    cancel: &'a Cancel,
    failure: Option<PersistenceError>,
}

impl<W: Write> Write for LimitedWriter<'_, W> {
    #[implements("FR-026-AC-8")]
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let checked = (|| {
            poll(self.cancel)?;
            let actual = u128::from(self.written) + bytes.len() as u128;
            if actual > u128::from(self.limit) {
                return Err(PersistenceError::OutputBytes {
                    bound: self.limit,
                    actual,
                });
            }
            self.output
                .admit_work(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
                .map_err(PersistenceError::Admission)?;
            self.inner.write_all(bytes)?;
            poll(self.cancel)?;
            self.written = u64::try_from(actual).map_err(|_| PersistenceError::OutputBytes {
                bound: self.limit,
                actual,
            })?;
            Ok(bytes.len())
        })();
        checked.map_err(|error| {
            self.failure = Some(error);
            io::Error::other("retained capture write refused")
        })
    }
    #[implements("FR-026-AC-8")]
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[implements("FR-026-AC-8")]
fn encode_to(
    sink: impl Write,
    value: &impl Serialize,
    limit: u64,
    output: &mut OutputAdmission,
    cancel: &Cancel,
    context: &Context<'_>,
) -> Result<u64, PersistenceError> {
    let mut writer = LimitedWriter {
        inner: sink,
        limit,
        written: 0,
        output,
        cancel,
        failure: None,
    };
    if let Err(error) = serde_json::to_writer(&mut writer, value) {
        if let Some(failure) = writer.failure.take() {
            return Err(failure);
        }
        if let Some(failure) = context.node_failure.take() {
            return Err(PersistenceError::Node(failure));
        }
        return Err(PersistenceError::Encoding(error));
    }
    writer.flush()?;
    Ok(writer.written)
}

struct Context<'a> {
    graph: &'a WireGraph,
    node_failure: RefCell<Option<WireIdError>>,
}
impl Context<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn node_json<E: serde::ser::Error>(&self, key: &NodeKey) -> Result<serde_json::Value, E> {
        match self.graph.wire_value(key) {
            Ok(value) => Ok(value),
            Err(error) => {
                self.node_failure.replace(Some(error));
                Err(E::custom("original node mapping refused"))
            }
        }
    }
}
struct Node<'a>(&'a NodeKey, &'a Context<'a>);
impl Serialize for Node<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.1.node_json::<S::Error>(self.0)?.serialize(serializer)
    }
}

struct Identity<'a>(&'a fsl_package_base::ObligationIdentity, &'a Context<'a>);
impl Serialize for Identity<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("ObligationIdentity", 3)?;
        object.serialize_field("node_id", &Node(self.0.node(), self.1))?;
        object.serialize_field("model", &self.0.model().map(|model| model.as_str()))?;
        object.serialize_field("ordinal", &self.0.ordinal())?;
        object.end()
    }
}

struct Occurrence<'a>(&'a OccurrenceKey, &'a Context<'a>);
impl Serialize for Occurrence<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("OccurrenceKey", 3)?;
        object.serialize_field("node_id", &Node(self.0.node(), self.1))?;
        object.serialize_field("role", self.0.origin().role().as_str())?;
        object.serialize_field("ordinal", &Decimal(&self.0.origin().ordinal()))?;
        object.end()
    }
}

struct Scalars<'a>(&'a ScalarLimits);
impl Serialize for Scalars<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(Some(11))?;
        for (name, value) in [
            ("integer_bits", self.0.integer_bits),
            ("decimal_digits", self.0.decimal_digits),
            ("scale_expansion", self.0.scale_expansion),
            ("text_input_bytes", self.0.text_input_bytes),
            ("text_scalars", self.0.text_scalars),
            ("normalized_scalars", self.0.normalized_scalars),
            ("unit_edges", self.0.unit_edges),
            ("value_occurrences", self.0.value_occurrences),
            ("work_units", self.0.work_units),
            ("result_units", self.0.result_units),
            ("projection_bytes", self.0.projection_bytes),
        ] {
            object.serialize_entry(name, &Decimal(&value))?;
        }
        object.end()
    }
}

struct Profiles<'a>(&'a [ProfileSelection]);
impl Serialize for Profiles<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Profile<'a> {
            profile: &'a str,
            value: &'a str,
        }
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for value in self.0 {
            sequence.serialize_element(&Profile {
                profile: value.profile(),
                value: value.value(),
            })?;
        }
        sequence.end()
    }
}

struct Operation<'a>(&'a FrameOperation);
impl Serialize for Operation<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("FrameOperation", 2)?;
        object.serialize_field("object", &self.0.object.render_dotted())?;
        object.serialize_field("operation", self.0.operation.as_str())?;
        object.end()
    }
}

struct Target<'a>(&'a ReplayTargetMembers);
impl Serialize for Target<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.function.is_some()
            || self.0.function_owner.is_some()
            || self.0.state_clause.is_some()
        {
            return Err(S::Error::custom(
                "original frame target has conflicting members",
            ));
        }
        let frame = self
            .0
            .frame_operation
            .as_ref()
            .ok_or_else(|| S::Error::custom("missing original frame target"))?;
        let mut object = serializer.serialize_struct("FrameTargetMembers", 1)?;
        object.serialize_field("frame_operation", &Operation(frame))?;
        object.end()
    }
}

struct WitnessSource<'a>(&'a str);
impl Serialize for WitnessSource<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("FrameReplaySource", 2)?;
        object.serialize_field("kind", "witness")?;
        object.serialize_field("transcript", self.0)?;
        object.end()
    }
}

struct Domains<'a>(&'a [DeclaredDomain], &'a Context<'a>);
impl Serialize for Domains<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for value in self.0 {
            sequence.serialize_element(&Domain(value, self.1))?;
        }
        sequence.end()
    }
}

struct Domain<'a>(&'a DeclaredDomain, &'a Context<'a>);
impl Serialize for Domain<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let kind = self
            .0
            .proof_bound()
            .kind()
            .map(|kind| serde_json::json!({"kind":kind.to_wire().replace('-', "_")}));
        let mut object = serializer.serialize_struct("DeclaredDomain", 3)?;
        object.serialize_field("domain", &DomainKeyView(self.0.domain(), self.1))?;
        object.serialize_field("kind", &kind)?;
        object.serialize_field("bound", &Bound(self.0.bound()))?;
        object.end()
    }
}

struct RequestView<'a> {
    wire: &'a ReplayRequestWire,
    rows: &'a [Provision<'a>],
    context: &'a Context<'a>,
}
impl Serialize for RequestView<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = self.wire;
        if wire.replay_target.arguments
            || wire.replay_target.occurrence_key.is_some()
            || wire.replay_target.over.is_some()
            || wire.invocation.is_some()
            || wire.source_invocation.is_some()
            || wire.observation.is_some()
            || wire.certificate.is_some()
        {
            return Err(S::Error::custom(
                "producer frame request has non-frame members",
            ));
        }
        let ReplaySource::Witness(source) = &wire.source else {
            return Err(S::Error::custom(
                "producer capture requires original Witness source",
            ));
        };
        let package = std::str::from_utf8(wire.package.bytes()).map_err(S::Error::custom)?;
        let package: &serde_json::value::RawValue =
            serde_json::from_str(package).map_err(S::Error::custom)?;
        #[derive(Serialize)]
        struct RequestTarget<'a> {
            members: Target<'a>,
            arguments: bool,
            occurrence_key: Option<()>,
            over: Option<()>,
        }
        let mut object = serializer.serialize_struct("ReplayRequest", 14)?;
        object.serialize_field("package", &package)?;
        object.serialize_field("profile_selections", &Profiles(&wire.profile_selections))?;
        object.serialize_field("dependencies", &Dependencies(&wire.dependencies))?;
        object.serialize_field(
            "replay_target",
            &RequestTarget {
                members: Target(&wire.replay_target.members),
                arguments: wire.replay_target.arguments,
                occurrence_key: None,
                over: None,
            },
        )?;
        object.serialize_field("source", &WitnessSource(source.transcript()))?;
        object.serialize_field(
            "obligation_identity",
            &Identity(&wire.obligation_identity, self.context),
        )?;
        object.serialize_field("backend", &wire.backend)?;
        object.serialize_field("state_environment", wire.state_environment.entries())?;
        object.serialize_field("accounting_limits", &Scalars(&wire.accounting_limits))?;
        object.serialize_field("stage_limits", &DecimalMap(&wire.stage_limits))?;
        object.serialize_field(
            "supplied_limits",
            &wire.supplied_limits.as_ref().map(Supplied),
        )?;
        object.serialize_field(
            "object_environment",
            &wire
                .object_environment
                .as_ref()
                .map(|value| value.to_value()),
        )?;
        object.serialize_field(
            "declared_domains",
            &Domains(&wire.declared_domains, self.context),
        )?;
        object.serialize_field("byte_provision", &Rows(self.rows))?;
        object.end()
    }
}

struct Rows<'a>(&'a [Provision<'a>]);
impl Serialize for Rows<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a> {
            authority: &'a str,
            identity: &'a str,
            bytes_path: &'a str,
        }
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for row in self.0 {
            sequence.serialize_element(&Row {
                authority: &row.authority,
                identity: &row.identity,
                bytes_path: &row.path,
            })?;
        }
        sequence.end()
    }
}

struct Dependencies<'a>(&'a [fsl_replay_base::request::DependencyEntryWire]);
impl Serialize for Dependencies<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Source<'a> {
            authority: &'a str,
            identity: &'a str,
        }
        #[derive(Serialize)]
        struct Dependency<'a> {
            identity: &'a str,
            sources: Vec<Source<'a>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            refinement_internals:
                &'a Option<Vec<filament_contract_model::CheckedRefinementInternal>>,
        }
        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
        for dependency in self.0 {
            let sources = dependency
                .sources
                .iter()
                .map(|(authority, identity)| Source {
                    authority,
                    identity,
                })
                .collect();
            sequence.serialize_element(&Dependency {
                identity: &dependency.identity,
                sources,
                refinement_internals: &dependency.refinement_internals,
            })?;
        }
        sequence.end()
    }
}

struct DecimalMap<'a>(&'a std::collections::BTreeMap<String, u64>);
impl Serialize for DecimalMap<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(Some(self.0.len()))?;
        for (name, bound) in self.0 {
            object.serialize_entry(name, &Decimal(bound))?;
        }
        object.end()
    }
}

struct PacketView<'a> {
    packet: &'a WitnessPacket<FrameCounterexample>,
    context: &'a Context<'a>,
}
impl Serialize for PacketView<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let missing =
            |field| S::Error::custom(format!("original producer packet is missing {field}"));
        let packet = self.packet;
        let identity = packet
            .obligation_identity
            .as_ref()
            .ok_or_else(|| missing("obligation_identity"))?;
        let occurrence = packet
            .occurrence_key
            .as_ref()
            .ok_or_else(|| missing("occurrence_key"))?;
        let clause = packet
            .clause_node
            .as_ref()
            .ok_or_else(|| missing("clause_node"))?;
        let profiles = packet
            .profile_selections
            .as_deref()
            .ok_or_else(|| missing("profile_selections"))?;
        let limits = packet
            .run_limits
            .as_ref()
            .ok_or_else(|| missing("run_limits"))?;
        let domains = packet
            .declared_domains
            .as_deref()
            .ok_or_else(|| missing("declared_domains"))?;
        let backend = packet.backend.as_ref().ok_or_else(|| missing("backend"))?;
        if !matches!(packet.trace_position.as_ref(), Some(None)) {
            return Err(missing("explicit null trace_position"));
        }
        let Some(EnvelopeSource::Witness(source)) = packet.source.as_ref() else {
            return Err(missing("original Witness source"));
        };
        let payload = packet
            .family_payload
            .as_ref()
            .ok_or_else(|| missing("family_payload"))?;
        let mut object = serializer.serialize_struct("FrameWitnessPacket", 11)?;
        object.serialize_field("obligation_identity", &Identity(identity, self.context))?;
        object.serialize_field("occurrence_key", &Occurrence(occurrence, self.context))?;
        object.serialize_field("clause_node", &Node(clause, self.context))?;
        object.serialize_field("replay_target", &Target(&packet.replay_target))?;
        object.serialize_field("profile_selections", &Profiles(profiles))?;
        object.serialize_field("run_limits", &Scalars(limits))?;
        object.serialize_field("declared_domains", &Domains(domains, self.context))?;
        object.serialize_field("backend", backend)?;
        object.serialize_field("trace_position", &Option::<()>::None)?;
        object.serialize_field("source", &WitnessSource(source.transcript()))?;
        object.serialize_field("family_payload", &Payload(payload, self.context))?;
        object.end()
    }
}

struct Payload<'a>(&'a FrameCounterexample, &'a Context<'a>);
impl Serialize for Payload<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Document<'a> {
            authority: &'a str,
            identity: &'a str,
        }
        let mut object = serializer.serialize_struct("FrameCounterexample", 5)?;
        object.serialize_field("anchor", &Node(&self.0.anchor, self.1))?;
        object.serialize_field("frame", &Node(&self.0.frame, self.1))?;
        object.serialize_field("occurrence", &Occurrence(&self.0.occurrence, self.1))?;
        object.serialize_field(
            "invocation",
            &Document {
                authority: &self.0.invocation.authority,
                identity: &self.0.invocation.identity,
            },
        )?;
        object.serialize_field("change", &Change(&self.0.change))?;
        object.end()
    }
}

struct Decimal<'a, T: std::fmt::Display>(&'a T);
impl<T: std::fmt::Display> Serialize for Decimal<'_, T> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self.0)
    }
}

struct DomainKeyView<'a>(&'a fsl_replay::DomainKey, &'a Context<'a>);
impl Serialize for DomainKeyView<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(Some(3))?;
        match self.0 {
            fsl_replay::DomainKey::Node { node, path } => {
                struct Path<'a>(&'a [u32]);
                impl Serialize for Path<'_> {
                    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
                    fn serialize<T: Serializer>(&self, serializer: T) -> Result<T::Ok, T::Error> {
                        let mut sequence = serializer.serialize_seq(Some(self.0.len()))?;
                        for value in self.0 {
                            sequence.serialize_element(&Decimal(value))?;
                        }
                        sequence.end()
                    }
                }
                object.serialize_entry("kind", "node")?;
                object.serialize_entry("node", &Node(node, self.1))?;
                object.serialize_entry("path", &Path(path))?;
            }
            fsl_replay::DomainKey::Population {
                member_type,
                ordinal,
            } => {
                object.serialize_entry("kind", "population")?;
                object.serialize_entry("member_type", &Node(member_type, self.1))?;
                object.serialize_entry("ordinal", &Decimal(ordinal))?;
            }
        }
        object.end()
    }
}

struct Bound<'a>(&'a fsl_replay::FiniteBound);
impl Serialize for Bound<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use fsl_replay::FiniteBound;
        let mut object = serializer.serialize_map(None)?;
        match self.0 {
            FiniteBound::Cardinality { maximum } => {
                object.serialize_entry("kind", "cardinality")?;
                object.serialize_entry("maximum", &Decimal(maximum))?;
            }
            FiniteBound::Depth { maximum } => {
                object.serialize_entry("kind", "depth")?;
                object.serialize_entry("maximum", &Decimal(maximum))?;
            }
            FiniteBound::IntegerRange(interval) => {
                object.serialize_entry("kind", "integer_range")?;
                object.serialize_entry("lower", &Decimal(interval.lower()))?;
                object.serialize_entry("upper", &Decimal(interval.upper()))?;
            }
            FiniteBound::Variants { members } => {
                object.serialize_entry("kind", "variants")?;
                object.serialize_entry("members", members)?;
            }
        }
        object.end()
    }
}

struct Supplied<'a>(&'a filament_semantic_value::supplied_stop::SuppliedLimits);
impl Serialize for Supplied<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("SuppliedLimits", 3)?;
        object.serialize_field(
            "admission_work_units",
            &Decimal(&self.0.admission_work_units()),
        )?;
        object.serialize_field(
            "conversion_work_units",
            &Decimal(&self.0.conversion_work_units()),
        )?;
        object.serialize_field(
            "numeric_magnitude_bits",
            &Decimal(&self.0.numeric_magnitude_bits()),
        )?;
        object.end()
    }
}

struct Object<'a>(&'a fsl_semantics_model::model::observation::SelectedObject);
impl Serialize for Object<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("SelectedObject", 2)?;
        object.serialize_field("population", self.0.population.as_str())?;
        object.serialize_field("key", &self.0.key)?;
        object.end()
    }
}

struct Declaration<'a>(&'a filament_checked::key::DeclarationKey);
impl Serialize for Declaration<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("DeclarationKey", 2)?;
        object.serialize_field("package", &self.0.package)?;
        object.serialize_field("node", &self.0.node)?;
        object.end()
    }
}

struct Change<'a>(&'a ClaimedChange);
impl Serialize for Change<'_> {
    #[implements("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_map(None)?;
        match self.0 {
            ClaimedChange::FieldWrite {
                object: selected,
                field,
            } => {
                object.serialize_entry("kind", "field_write")?;
                object.serialize_entry("object", &Object(selected))?;
                object.serialize_entry("field", field)?;
            }
            ClaimedChange::Created {
                object: selected,
                type_name,
            } => {
                object.serialize_entry("kind", "created")?;
                object.serialize_entry("object", &Object(selected))?;
                object.serialize_entry("type_name", &Declaration(type_name))?;
            }
            ClaimedChange::Deleted {
                object: selected,
                type_name,
            } => {
                object.serialize_entry("kind", "deleted")?;
                object.serialize_entry("object", &Object(selected))?;
                object.serialize_entry("type_name", &Declaration(type_name))?;
            }
            ClaimedChange::Retyped {
                object: selected,
                pre_type,
                post_type,
            } => {
                object.serialize_entry("kind", "retyped")?;
                object.serialize_entry("object", &Object(selected))?;
                object.serialize_entry("pre_type", &Declaration(pre_type))?;
                object.serialize_entry("post_type", &Declaration(post_type))?;
            }
            ClaimedChange::Link {
                relationship,
                difference,
                source,
                target,
            } => {
                use fsl_semantics_model::model::observation::LinkDifference;
                #[derive(Serialize)]
                struct Difference {
                    kind: &'static str,
                }
                let kind = match difference {
                    LinkDifference::Added => "added",
                    LinkDifference::Removed => "removed",
                };
                object.serialize_entry("kind", "link")?;
                object.serialize_entry("relationship", &Declaration(relationship))?;
                object.serialize_entry("difference", &Difference { kind })?;
                object.serialize_entry("source", &Object(source))?;
                object.serialize_entry("target", &Object(target))?;
            }
        }
        object.end()
    }
}

#[cfg(test)]
mod tests {
    use fsl_replay::{DomainKey, DomainKind, FiniteBound, ProofBound};
    use fsl_semantics_model::model::key::PopulationKey;
    use fsl_semantics_model::model::observation::{LinkDifference, SelectedObject};
    use ix_trace_rs::trace;
    use serde_json::json;

    use super::*;

    #[test]
    #[trace("FR-026-AC-8", "FR-026-AC-9", "FSpec-FR-336-AC-24")]
    fn typed_transport_writer_keeps_the_fixed_identity_and_independent_limits() {
        use filament_exact::Identifier;
        use fsl_foundation::QualifiedName;
        use fsl_replay::{Origin, ReplayPackage, RequestTargetWire, Role};
        use fsl_replay_base::witness::Witness;
        use fsl_semantics_model::model::observation::DocumentRef;

        // This fixture exercises the transport serializer only. Native package
        // and replay admission belong to the typed reader and Codegen.
        let package_bytes = br#"{"accounting_identity":"filament.value.accounting/v2","contract_version":"filament.checked-package/v3","name":"fixture"}"#;
        let package = ReplayPackage::read(package_bytes, u64::MAX).unwrap();
        let node = NodeKey::new(
            "fixture",
            vec![filament_exact::PathSegment::Text("frame".into())],
            0,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = WireGraph::new([&id]).unwrap();
        let identity = fsl_package_base::ObligationIdentity::new(node.clone(), None, 0);
        let occurrence = OccurrenceKey::new(node.clone(), Origin::new(Role::new("generated"), 0));
        let target = ReplayTargetMembers {
            frame_operation: Some(FrameOperation {
                object: QualifiedName::new(vec![
                    Identifier::new("M").unwrap(),
                    Identifier::new("T").unwrap(),
                ])
                .unwrap(),
                operation: Identifier::new("deposit").unwrap(),
            }),
            ..Default::default()
        };
        let witness = Witness::parse("<<<assertion|h|plain check|x=1>>>").unwrap();
        let accounting_limits = ScalarLimits {
            integer_bits: 64,
            decimal_digits: 20,
            scale_expansion: 32,
            text_input_bytes: 128,
            text_scalars: 64,
            normalized_scalars: 64,
            unit_edges: 32,
            value_occurrences: 64,
            work_units: 71,
            result_units: 128,
            projection_bytes: 256,
        };
        let run_limits = ScalarLimits {
            work_units: 83,
            ..accounting_limits
        };
        let wire = ReplayRequestWire {
            package,
            profile_selections: Vec::new(),
            dependencies: Vec::new(),
            replay_target: RequestTargetWire {
                members: target.clone(),
                ..Default::default()
            },
            source: ReplaySource::Witness(witness.clone()),
            invocation: None,
            observation: None,
            source_invocation: None,
            certificate: None,
            obligation_identity: identity.clone(),
            backend: "fixture-backend".into(),
            state_environment: Default::default(),
            accounting_limits,
            stage_limits: Default::default(),
            supplied_limits: None,
            object_environment: None,
            declared_domains: Vec::new(),
            byte_provision: Vec::new(),
            documents: Vec::new(),
        };
        let packet = WitnessPacket {
            obligation_identity: Some(identity),
            occurrence_key: Some(occurrence.clone()),
            clause_node: Some(node.clone()),
            replay_target: target,
            profile_selections: Some(Vec::new()),
            run_limits: Some(run_limits),
            declared_domains: Some(Vec::new()),
            backend: Some("fixture-backend".into()),
            trace_position: Some(None),
            source: Some(EnvelopeSource::Witness(witness)),
            family_payload: Some(FrameCounterexample {
                anchor: node.clone(),
                frame: node,
                occurrence,
                invocation: DocumentRef {
                    authority: "fixture".into(),
                    identity: "invocation".into(),
                },
                change: ClaimedChange::FieldWrite {
                    object: object("account"),
                    field: "audit".into(),
                },
            }),
        };
        let context = Context {
            graph: &graph,
            node_failure: RefCell::new(None),
        };
        let rows = provisions(&wire).unwrap();
        let view = FrameTransport {
            format: FRAME_REPLAY_FORMAT.into(),
            accounting_identity: FRAME_ACCOUNTING_IDENTITY.into(),
            request: RequestView {
                wire: &wire,
                rows: &rows,
                context: &context,
            },
            envelope: PacketView {
                packet: &packet,
                context: &context,
            },
        };
        let bytes = serde_json::to_vec(&view).unwrap();
        let raw = super::super::read_from(bytes.as_slice(), bytes.len(), &Cancel::new()).unwrap();
        let transport: FrameTransport<'_> = raw.decode().unwrap();
        assert_eq!(transport.accounting_identity, FRAME_ACCOUNTING_IDENTITY);
        let request: serde_json::Value = serde_json::from_str(transport.request.get()).unwrap();
        let envelope: serde_json::Value = serde_json::from_str(transport.envelope.get()).unwrap();
        assert!(request.get("accounting_policy").is_none());
        assert_eq!(
            request["package"]["accounting_identity"],
            FRAME_ACCOUNTING_IDENTITY
        );
        assert_eq!(
            request["accounting_limits"],
            serde_json::to_value(Scalars(&accounting_limits)).unwrap()
        );
        assert_eq!(
            envelope["run_limits"],
            serde_json::to_value(Scalars(&run_limits)).unwrap()
        );
        assert_ne!(request["accounting_limits"], envelope["run_limits"]);
        let request_raw: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(transport.request.get()).unwrap();
        assert_eq!(request_raw["package"].get().as_bytes(), package_bytes);
    }

    #[test]
    #[trace("FR-026-AC-5", "FR-026-AC-8", "FR-026-AC-9", "FSpec-FR-336-AC-24")]
    fn serialized_witness_keeps_exact_text_at_the_original_envelope_bound() {
        use fsl_replay_base::witness::EnvelopeSource;
        use serde_json::Value;

        let fixture = filament_specification::published_file(
            "proposals/conformance-corpus-v1/fixtures/frame-replay-structural/packet.json",
        )
        .expect("published packet");
        let schema = super::super::schema_for("FrameWitnessPacket").expect("packet schema");
        let node = NodeKey::new(
            "example",
            vec![
                filament_exact::PathSegment::Text("App".to_owned()),
                filament_exact::PathSegment::Text("check".to_owned()),
            ],
            0,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = WireGraph::new([&id]).unwrap();
        let cancel = Cancel::new();

        for (transcript, backend, wire_format) in [
            (
                "<<<assertion|h|plain check|x=1>>>",
                "plain-backend",
                FRAME_REPLAY_FORMAT,
            ),
            (
                "<<<assertion|h|first line\nsecond \"quoted\" \\ line|x=1>>>",
                "backend-\"quoted\"",
                r"native\u002dframe-replay/2",
            ),
        ] {
            let mut envelope: Value = serde_json::from_slice(fixture).unwrap();
            envelope["source"] = serde_json::to_value(WitnessSource(transcript)).unwrap();
            envelope["backend"] = json!(backend);
            envelope["declared_domains"] = json!([]);
            assert!(schema.is_valid(&envelope), "{envelope}");
            let encoded = serde_json::to_string(&FrameTransport {
                format: FRAME_REPLAY_FORMAT.into(),
                accounting_identity: FRAME_ACCOUNTING_IDENTITY.into(),
                request: json!({}),
                envelope,
            })
            .unwrap()
            .replacen(FRAME_REPLAY_FORMAT, wire_format, 1);
            let raw = super::super::read_from(encoded.as_bytes(), encoded.len(), &cancel).unwrap();
            assert_eq!(raw.value()["format"], FRAME_REPLAY_FORMAT);
            let transport: FrameTransport<'_> = raw.decode().unwrap();
            assert_eq!(transport.format, FRAME_REPLAY_FORMAT);
            assert_eq!(transport.accounting_identity, FRAME_ACCOUNTING_IDENTITY);
            let bound = u64::try_from(transport.envelope.get().len()).unwrap();
            let limits = fsl_replay::ReplayLimits::default();
            assert!(matches!(
                transport.packet(&graph, limits.with_input_bytes(bound - 1), &cancel),
                Err(super::super::IntakeError::EnvelopeBound(error))
                    if error.actual == u128::from(bound) && error.bound == bound - 1
            ));
            let packet = transport
                .packet(&graph, limits.with_input_bytes(bound), &cancel)
                .expect("the original encoded envelope fits at its exact bound");
            assert_eq!(packet.backend.as_deref(), Some(backend));
            let Some(EnvelopeSource::Witness(witness)) = packet.source else {
                panic!("the reader must retain the witness source");
            };
            assert_eq!(witness.transcript().as_bytes(), transcript.as_bytes());
        }
    }

    fn object(key: &str) -> SelectedObject {
        SelectedObject {
            population: PopulationKey::decode("ix://test/bank/accounts".to_owned()),
            key: key.to_owned(),
        }
    }

    fn declaration(node: &str) -> filament_checked::key::DeclarationKey {
        filament_checked::key::DeclarationKey {
            package: "test/bank".to_owned(),
            node: node.to_owned(),
        }
    }

    // Structural wire controls only; these do not run a backend or frame replay.
    #[test]
    #[trace("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn every_change_arm_keeps_complete_independent_wire_values() {
        let selected = json!({"population":"ix://test/bank/accounts","key":"account"});
        let peer = json!({"population":"ix://test/bank/accounts","key":"peer"});
        let account_type = json!({"package":"test/bank","node":"Account"});
        let cases = [
            (
                ClaimedChange::FieldWrite {
                    object: object("account"),
                    field: "audit".to_owned(),
                },
                json!({"kind":"field_write","object":selected,"field":"audit"}),
            ),
            (
                ClaimedChange::Created {
                    object: object("account"),
                    type_name: declaration("Account"),
                },
                json!({"kind":"created","object":selected,"type_name":account_type}),
            ),
            (
                ClaimedChange::Deleted {
                    object: object("account"),
                    type_name: declaration("Account"),
                },
                json!({"kind":"deleted","object":selected,"type_name":account_type}),
            ),
            (
                ClaimedChange::Retyped {
                    object: object("account"),
                    pre_type: declaration("Account"),
                    post_type: declaration("Archived"),
                },
                json!({"kind":"retyped","object":selected,"pre_type":account_type,"post_type":{"package":"test/bank","node":"Archived"}}),
            ),
            (
                ClaimedChange::Link {
                    relationship: declaration("Owns"),
                    difference: LinkDifference::Added,
                    source: object("account"),
                    target: object("peer"),
                },
                json!({"kind":"link","relationship":{"package":"test/bank","node":"Owns"},"difference":{"kind":"added"},"source":selected,"target":peer}),
            ),
            (
                ClaimedChange::Link {
                    relationship: declaration("Owns"),
                    difference: LinkDifference::Removed,
                    source: object("account"),
                    target: object("peer"),
                },
                json!({"kind":"link","relationship":{"package":"test/bank","node":"Owns"},"difference":{"kind":"removed"},"source":selected,"target":peer}),
            ),
        ];
        let schema =
            super::super::schema_for("ClaimedFrameChange").expect("published change schema");
        for (change, expected) in cases {
            let written = serde_json::to_value(Change(&change)).expect("typed change encodes");
            assert_eq!(written, expected);
            assert!(schema.is_valid(&written));
        }
    }

    #[test]
    #[trace("FR-026-AC-8", "FSpec-FR-336-AC-24")]
    fn profile_and_domain_projection_preserves_original_order_and_full_keys() {
        let node = NodeKey::new(
            "codec",
            vec![filament_exact::PathSegment::Text("parameter".to_owned())],
            0,
        )
        .unwrap();
        let id = fsl_package_base::wire_id::structural_id(&node);
        let graph = WireGraph::new([&id]).unwrap();
        let context = Context {
            graph: &graph,
            node_failure: RefCell::new(None),
        };
        let profiles = [
            ProfileSelection::new("zeta".to_owned(), "value-z".to_owned()),
            ProfileSelection::new("alpha".to_owned(), "value-a".to_owned()),
        ];
        assert_eq!(
            serde_json::to_value(Profiles(&profiles)).unwrap(),
            json!([{"profile":"zeta","value":"value-z"},{"profile":"alpha","value":"value-a"}])
        );
        let domains = [
            DeclaredDomain::new(
                ProofBound::new(
                    DomainKey::Node {
                        node: node.clone(),
                        path: vec![2, 0],
                    },
                    Some(DomainKind::Integer),
                    FiniteBound::integer_range((-3_i64).into(), 9_i64.into()).unwrap(),
                )
                .unwrap(),
            ),
            DeclaredDomain::new(
                ProofBound::new(
                    DomainKey::Population {
                        member_type: node.clone(),
                        ordinal: 1,
                    },
                    Some(DomainKind::Population),
                    FiniteBound::cardinality(17),
                )
                .unwrap(),
            ),
        ];
        assert_eq!(
            serde_json::to_value(Domains(&domains, &context)).unwrap(),
            json!([
                {"domain":{"kind":"node","node":{"package":"codec","path":["parameter"],"ordinal":0},"path":["2","0"]},"kind":{"kind":"integer"},"bound":{"kind":"integer_range","lower":"-3","upper":"9"}},
                {"domain":{"kind":"population","member_type":{"package":"codec","path":["parameter"],"ordinal":0},"ordinal":"1"},"kind":{"kind":"population"},"bound":{"kind":"cardinality","maximum":"17"}}
            ])
        );
    }
}
