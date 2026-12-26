// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed, read-only evidence boundary for review qualification (PLAT-1894).
//!
//! This module deliberately owns normalization and qualification, not network
//! credentials or provider-specific clients. A GitHub, Linear, relay, or CI
//! reader implements [`EvidenceSource`] and returns source-scoped records. Raw
//! provider payloads must remain in the adapter and are never retained here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The case and exact execution context against which every item is checked.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct EvidenceBinding {
    pub case_id: String,
    pub repository: String,
    pub revision: String,
    pub attempt: String,
}

/// A content digest is an integrity hint and is not a substitute for revision
/// or attempt identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentDigest(pub String);

/// Authorities whose claims have distinct semantics and event namespaces.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SourceAuthority {
    GitHub,
    Linear,
    Relay,
    Ci,
}

/// Source-specific event identity. Event ids are never compared across sources.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct SourceEventId {
    pub authority: SourceAuthority,
    pub id: String,
}

/// Normalized event semantics, preserving who made the claim and what kind it is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceClaim {
    pub actor: Option<String>,
    pub kind: ClaimKind,
    pub value: String,
}

/// Review and automation claim classes remain distinct through normalization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClaimKind {
    Review,
    Check,
    Delivery,
    Receipt,
    Acknowledgement,
    TicketState,
    Assignment,
    InterimReview,
    FinalDisposition,
    GateOutcome,
    BuildOutcome,
    Other,
}

/// Source-owned position; ordering is meaningful only within the same source
/// authority and domain. Missing position remains missing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceOrder {
    pub authority: SourceAuthority,
    pub domain: String,
    pub position: Option<u64>,
}

/// One normalized observation from exactly one source authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Observation {
    pub event: SourceEventId,
    pub binding: EvidenceBinding,
    pub content_digest: Option<ContentDigest>,
    pub claim: SourceClaim,
    /// Timestamp as supplied by the authority. Ordering uses [`SourceOrder`],
    /// never a synthesized cross-source timestamp comparison.
    pub event_time: Option<String>,
    pub order: SourceOrder,
    pub correlation_id: Option<String>,
}

/// Coverage is reported per source, independently of event correlation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceCoverage {
    Complete,
    Partial,
    Unavailable,
    Denied,
    Unbound,
}

/// Sanitized summary produced by a source reader. It contains no request secrets
/// or raw response body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceRead {
    pub authority: SourceAuthority,
    pub coverage: SourceCoverage,
    pub observations: Vec<Observation>,
    pub correlated_events: BTreeSet<String>,
}

/// Read-only integration seam for source adapters.
pub trait EvidenceSource {
    type Error;

    /// Authority represented by this reader.
    fn authority(&self) -> SourceAuthority;

    /// Read the requested scope. Implementations must not mutate the source.
    fn read(&self, binding: &EvidenceBinding) -> Result<SourceRead, Self::Error>;
}

/// Convert a failed or denied source read into explicit unavailable coverage.
/// The error value is discarded so credentials and raw provider messages do
/// not enter the evidence record.
pub fn read_source(source: &impl EvidenceSource, binding: &EvidenceBinding) -> SourceRead {
    match source.read(binding) {
        Ok(read) if read.authority == source.authority() => read,
        Ok(_) | Err(_) => SourceRead {
            authority: source.authority(),
            coverage: SourceCoverage::Unavailable,
            observations: Vec::new(),
            correlated_events: BTreeSet::new(),
        },
    }
}

/// A source without a case-scoped read endpoint. This is the current relay
/// integration result: `agent-msg log --receipts` is global and cannot prove
/// repository, revision, or attempt binding, so no message payload is read.
#[derive(Clone, Copy, Debug)]
pub struct UnboundSource {
    authority: SourceAuthority,
}

impl UnboundSource {
    /// Construct a source whose available interface cannot prove requested scope.
    pub const fn new(authority: SourceAuthority) -> Self {
        Self { authority }
    }
}

impl EvidenceSource for UnboundSource {
    type Error = std::convert::Infallible;

    fn authority(&self) -> SourceAuthority {
        self.authority
    }

    fn read(&self, _binding: &EvidenceBinding) -> Result<SourceRead, Self::Error> {
        Ok(SourceRead {
            authority: self.authority,
            coverage: SourceCoverage::Unbound,
            observations: Vec::new(),
            correlated_events: BTreeSet::new(),
        })
    }
}

/// A separate FSL analyze/body protocol certificate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnalyzeCertificate {
    binding: EvidenceBinding,
    passed: bool,
    certificate_id: String,
    exit_code: u8,
    document: serde_json::Value,
}

impl AnalyzeCertificate {
    /// Exact case/repository/revision/attempt binding used for the request.
    pub fn binding(&self) -> &EvidenceBinding {
        &self.binding
    }

    /// FSL's native-analyze exit code.
    pub fn exit_code(&self) -> u8 {
        self.exit_code
    }

    /// The actual FSL outcome document, including its protocol certificate.
    pub fn document(&self) -> &serde_json::Value {
        &self.document
    }

    /// Whether FSL accepted the protocol certificate.
    pub fn passed(&self) -> bool {
        self.passed
    }
}

/// A separate FR-1050 native-run/trace temporal result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemporalResult {
    binding: EvidenceBinding,
    passed: bool,
    trace_id: String,
    exit_code: u8,
    document: serde_json::Value,
}

impl TemporalResult {
    /// Exact case/repository/revision/attempt binding used for the request.
    pub fn binding(&self) -> &EvidenceBinding {
        &self.binding
    }

    /// FSL's native-run exit code.
    pub fn exit_code(&self) -> u8 {
        self.exit_code
    }

    /// The actual FSL temporal outcome document.
    pub fn document(&self) -> &serde_json::Value {
        &self.document
    }

    /// Whether FSL's temporal trace accepted the normalized events.
    pub fn passed(&self) -> bool {
        self.passed
    }
}

/// Combined record retains the two independently produced protocol results.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CombinedEvidence {
    pub analyze: Option<AnalyzeCertificate>,
    pub temporal: Option<TemporalResult>,
    pub source_reads: Vec<SourceRead>,
    request_binding_verified: bool,
    complete_empty: bool,
}

/// Output of the typed request encoder. It binds the generated request bytes to
/// the exact inputs consumed by the encoder; its constructor keeps the event
/// sequence and binding together for the execution boundary.
pub struct EncodedNativeRequests {
    binding: EvidenceBinding,
    observations: Vec<Observation>,
    files: BTreeMap<String, Vec<u8>>,
    analyze_request: String,
    run_request: String,
    extracted_body_file: String,
    model_identity: String,
}

impl EncodedNativeRequests {
    /// Construct an encoded pair with all dependent files needed by FSL.
    /// File names are relative and must not contain path traversal components.
    pub fn new(
        binding: &EvidenceBinding,
        observations: &[Observation],
        files: BTreeMap<String, Vec<u8>>,
        analyze_request: impl Into<String>,
        run_request: impl Into<String>,
        extracted_body_file: impl Into<String>,
        model_identity: impl Into<String>,
    ) -> Self {
        Self {
            binding: binding.clone(),
            observations: observations.to_vec(),
            files,
            analyze_request: analyze_request.into(),
            run_request: run_request.into(),
            extracted_body_file: extracted_body_file.into(),
            model_identity: model_identity.into(),
        }
    }
}

/// Build native-analyze/body and native-run/trace files from the same typed
/// binding and source observations.
pub trait NativeRequestEncoder {
    /// Build request files without retaining source credentials or raw payloads.
    fn encode(
        &self,
        binding: &EvidenceBinding,
        observations: &[Observation],
    ) -> Result<EncodedNativeRequests, String>;
}

/// Build, validate, and execute both FSL channels from normalized observations.
pub fn execute_observations(
    expected: &EvidenceBinding,
    required_sources: &[SourceAuthority],
    source_reads: Vec<SourceRead>,
    encoder: &impl NativeRequestEncoder,
) -> Result<CombinedEvidence, Box<fsl_command::command::RunError>> {
    let observations: Vec<_> = source_reads
        .iter()
        .flat_map(|read| read.observations.iter().cloned())
        .collect();
    if observations
        .iter()
        .any(|observation| observation.binding != *expected)
    {
        return Ok(CombinedEvidence {
            analyze: None,
            temporal: None,
            source_reads,
            request_binding_verified: false,
            complete_empty: false,
        });
    }
    if observations.is_empty() {
        let complete_empty = !required_sources.is_empty()
            && required_sources.iter().all(|authority| {
                source_reads.iter().any(|read| {
                    read.authority == *authority
                        && read.coverage == SourceCoverage::Complete
                        && read.observations.is_empty()
                })
            });
        return Ok(CombinedEvidence {
            analyze: None,
            temporal: None,
            source_reads,
            request_binding_verified: true,
            complete_empty,
        });
    }
    let encoded = encoder
        .encode(expected, &observations)
        .map_err(|_| request_refusal())?;
    if encoded.binding != *expected || encoded.observations != observations {
        return Ok(CombinedEvidence {
            analyze: None,
            temporal: None,
            source_reads,
            request_binding_verified: false,
            complete_empty: false,
        });
    }
    if !safe_relative_name(&encoded.analyze_request)
        || !safe_relative_name(&encoded.run_request)
        || !safe_relative_name(&encoded.extracted_body_file)
        || !encoded.files.contains_key(&encoded.analyze_request)
        || !encoded.files.contains_key(&encoded.run_request)
        || encoded.files.contains_key(&encoded.extracted_body_file)
        || encoded.files.keys().any(|name| !safe_relative_name(name))
    {
        return Ok(CombinedEvidence {
            analyze: None,
            temporal: None,
            source_reads,
            request_binding_verified: false,
            complete_empty: false,
        });
    }
    if !request_pair_is_bound(
        expected,
        &observations,
        &encoded,
        &encoded.files[&encoded.analyze_request],
        &encoded.files[&encoded.run_request],
    ) {
        return Ok(CombinedEvidence {
            analyze: None,
            temporal: None,
            source_reads,
            request_binding_verified: false,
            complete_empty: false,
        });
    }
    let directory = tempfile::Builder::new()
        .prefix("filament-driver-review-")
        .tempdir()
        .map_err(|_| request_refusal())?;
    for (name, bytes) in &encoded.files {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(directory.path().join(name))
            .map_err(|_| request_refusal())?;
        use std::io::Write;
        file.write_all(bytes).map_err(|_| request_refusal())?;
    }
    execute_native_files(expected, &encoded, directory.path(), source_reads)
}

fn execute_native_files(
    expected: &EvidenceBinding,
    encoded: &EncodedNativeRequests,
    directory: &Path,
    source_reads: Vec<SourceRead>,
) -> Result<CombinedEvidence, Box<fsl_command::command::RunError>> {
    use fsl_command::command::{CommandLimits, RequestOverrides, RunLimits};
    use fsl_replay::Cancel;

    let registration_fault = |_| {
        Box::new(fsl_command::command::RunError {
            cause: fsl_command::command::RunCause::AnalyzeFault,
            sources: fsl_command::Sources::default(),
        })
    };
    let negotiation = crate::AnalyzeNegotiation::fsl().map_err(registration_fault)?;
    let engines = crate::run_engines(Vec::new()).map_err(registration_fault)?;
    let options = fsl_analyze::provider::ProviderOptions::default();
    let cancel = Cancel::new();
    let temporal = fsl_command::command::run_with_providers_and_limits_and_overrides(
        &directory.join(&encoded.run_request),
        RunLimits::default(),
        &RequestOverrides::default(),
        &negotiation,
        engines,
        &options,
        &cancel,
    )?;
    let temporal_document = temporal.value.as_value().clone();
    let body = match extracted_body(&temporal_document) {
        Some(body) if body_contains_binding(&body, expected) => body,
        _ => {
            return Ok(CombinedEvidence {
                analyze: None,
                temporal: Some(TemporalResult {
                    binding: expected.clone(),
                    passed: false,
                    trace_id: "fsl-native-run".into(),
                    exit_code: temporal.exit_code,
                    document: temporal_document,
                }),
                source_reads,
                request_binding_verified: false,
                complete_empty: false,
            });
        }
    };
    let mut body_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(directory.join(&encoded.extracted_body_file))
        .map_err(|_| request_refusal())?;
    use std::io::Write;
    body_file.write_all(&body).map_err(|_| request_refusal())?;
    drop(body_file);
    let analyze_request = directory.join(&encoded.analyze_request);
    let analyze = crate::analyze(
        &analyze_request,
        RunLimits::default(),
        &CommandLimits::analyze(),
        &negotiation,
        engines,
        &options,
        &cancel,
    )?;
    Ok(CombinedEvidence {
        analyze: Some(AnalyzeCertificate {
            binding: expected.clone(),
            passed: analyze.exit_code == 0
                && analyze
                    .value
                    .as_value()
                    .pointer("/items/0/certificate/accepted")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true),
            certificate_id: "fsl-native-analyze".into(),
            exit_code: analyze.exit_code,
            document: analyze.value.as_value().clone(),
        }),
        temporal: Some(TemporalResult {
            binding: expected.clone(),
            passed: temporal.exit_code == 0
                && temporal
                    .value
                    .as_value()
                    .pointer("/axes/truth")
                    .and_then(|v| v.as_str())
                    == Some("true"),
            trace_id: "fsl-native-run".into(),
            exit_code: temporal.exit_code,
            document: temporal_document,
        }),
        source_reads,
        request_binding_verified: true,
        complete_empty: false,
    })
}

fn request_refusal() -> Box<fsl_command::command::RunError> {
    Box::new(fsl_command::command::RunError {
        cause: fsl_command::command::RunCause::AnalyzeFault,
        sources: fsl_command::Sources::default(),
    })
}

fn safe_relative_name(name: &str) -> bool {
    let path = Path::new(name);
    let mut components = path.components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

/// Qualification never treats missing, conflicting, or unbound data as success.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Qualification {
    Accepted,
    CompleteEmpty,
    Indeterminate,
    Rejected,
}

/// Why evidence could not be qualified.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndeterminateCause {
    MissingProtocolResult,
    BindingMismatch,
    IncompleteCoverage,
    EventConflict,
    ActorMismatch,
    OrderingAmbiguous,
    DuplicateSource,
    UnsupportedClaim,
}

/// Result of checking a combined evidence record against the requested scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QualificationResult {
    pub qualification: Qualification,
    pub cause: Option<IndeterminateCause>,
    pub per_source_coverage: BTreeMap<SourceAuthority, SourceCoverage>,
    pub correlated_event_count: usize,
}

/// Check the evidence record without collapsing coverage, correlation, ordering,
/// actor identity, or the two FSL result channels.
pub fn qualify(
    expected: &EvidenceBinding,
    required_sources: &[SourceAuthority],
    expected_reviewer: Option<&str>,
    evidence: &CombinedEvidence,
) -> QualificationResult {
    let mut coverages = BTreeMap::new();
    let mut correlations = BTreeSet::new();
    let mut events: BTreeMap<SourceEventId, Observation> = BTreeMap::new();
    let mut order_slots: BTreeMap<(SourceAuthority, String, u64), SourceEventId> = BTreeMap::new();

    let mut cause = None;
    if !evidence.request_binding_verified {
        cause.get_or_insert(IndeterminateCause::BindingMismatch);
    }
    for read in &evidence.source_reads {
        if coverages.insert(read.authority, read.coverage).is_some() {
            cause.get_or_insert(IndeterminateCause::DuplicateSource);
        }
        correlations.extend(
            read.correlated_events
                .iter()
                .map(|event| (read.authority, event.clone())),
        );
        for observation in &read.observations {
            if observation.event.authority != read.authority
                || observation.order.authority != read.authority
                || observation.binding != *expected
            {
                cause.get_or_insert(IndeterminateCause::BindingMismatch);
            }
            if matches!(
                observation.claim.kind,
                ClaimKind::Review | ClaimKind::InterimReview | ClaimKind::FinalDisposition
            ) && expected_reviewer
                .is_some_and(|actor| observation.claim.actor.as_deref() != Some(actor))
            {
                cause.get_or_insert(IndeterminateCause::ActorMismatch);
            }
            if !claim_allowed_by(observation.event.authority, observation.claim.kind) {
                cause.get_or_insert(IndeterminateCause::UnsupportedClaim);
            }
            if let Some(previous) = events.insert(observation.event.clone(), observation.clone()) {
                if previous != *observation {
                    cause.get_or_insert(IndeterminateCause::EventConflict);
                }
            }
            if let Some(position) = observation.order.position {
                let key = (
                    observation.order.authority,
                    observation.order.domain.clone(),
                    position,
                );
                if let Some(previous) = order_slots.insert(key, observation.event.clone()) {
                    if previous != observation.event {
                        cause.get_or_insert(IndeterminateCause::OrderingAmbiguous);
                    }
                }
            }
        }
    }

    if required_sources.is_empty() {
        cause.get_or_insert(IndeterminateCause::IncompleteCoverage);
    }
    for source in required_sources {
        if coverages.get(source) != Some(&SourceCoverage::Complete) {
            cause.get_or_insert(IndeterminateCause::IncompleteCoverage);
        }
    }
    if evidence.complete_empty
        && (!events.is_empty()
            || required_sources.is_empty()
            || required_sources.iter().any(|source| {
                coverages.get(source) != Some(&SourceCoverage::Complete)
                    || evidence
                        .source_reads
                        .iter()
                        .filter(|read| read.authority == *source)
                        .count()
                        != 1
            }))
    {
        cause.get_or_insert(IndeterminateCause::IncompleteCoverage);
    }
    if !evidence.complete_empty && (evidence.analyze.is_none() || evidence.temporal.is_none()) {
        cause.get_or_insert(IndeterminateCause::MissingProtocolResult);
    }
    if evidence
        .analyze
        .as_ref()
        .is_some_and(|result| result.binding != *expected)
        || evidence
            .temporal
            .as_ref()
            .is_some_and(|result| result.binding != *expected)
    {
        cause.get_or_insert(IndeterminateCause::BindingMismatch);
    }

    let qualification = if cause.is_some() {
        Qualification::Indeterminate
    } else if evidence.complete_empty {
        Qualification::CompleteEmpty
    } else if evidence
        .analyze
        .as_ref()
        .is_some_and(|result| !result.passed)
        || evidence
            .temporal
            .as_ref()
            .is_some_and(|result| !result.passed)
    {
        Qualification::Rejected
    } else {
        Qualification::Accepted
    };
    QualificationResult {
        qualification,
        cause,
        per_source_coverage: coverages,
        correlated_event_count: correlations.len(),
    }
}

/// Enforce each source's authority boundary; a source cannot establish another
/// system's event class merely by returning it in the shared envelope.
fn claim_allowed_by(authority: SourceAuthority, kind: ClaimKind) -> bool {
    match authority {
        SourceAuthority::GitHub => matches!(
            kind,
            ClaimKind::Review
                | ClaimKind::Check
                | ClaimKind::InterimReview
                | ClaimKind::FinalDisposition
        ),
        SourceAuthority::Linear => matches!(kind, ClaimKind::TicketState | ClaimKind::Assignment),
        SourceAuthority::Relay => matches!(
            kind,
            ClaimKind::Delivery | ClaimKind::Receipt | ClaimKind::Acknowledgement
        ),
        SourceAuthority::Ci => matches!(kind, ClaimKind::GateOutcome | ClaimKind::BuildOutcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> EvidenceBinding {
        EvidenceBinding {
            case_id: "PLAT-1894".into(),
            repository: "agent-ix/filament-driver".into(),
            revision: "abc123".into(),
            attempt: "run-7".into(),
        }
    }

    fn observation(authority: SourceAuthority, id: &str, pos: u64) -> Observation {
        Observation {
            event: SourceEventId {
                authority,
                id: id.into(),
            },
            binding: binding(),
            content_digest: Some(ContentDigest("sha256:fixture".into())),
            claim: SourceClaim {
                actor: Some(
                    match authority {
                        SourceAuthority::GitHub => "reviewer@example.test",
                        SourceAuthority::Linear => "ticket-assignee@example.test",
                        SourceAuthority::Relay => "relay-daemon",
                        SourceAuthority::Ci => "ci-runner",
                    }
                    .into(),
                ),
                kind: match authority {
                    SourceAuthority::GitHub => ClaimKind::Review,
                    SourceAuthority::Linear => ClaimKind::Assignment,
                    SourceAuthority::Relay => ClaimKind::Acknowledgement,
                    SourceAuthority::Ci => ClaimKind::GateOutcome,
                },
                value: "pass".into(),
            },
            event_time: Some("2026-12-06T12:00:00Z".into()),
            order: SourceOrder {
                authority,
                domain: "fixture".into(),
                position: Some(pos),
            },
            correlation_id: Some("corr-1".into()),
        }
    }

    fn read(authority: SourceAuthority, observation: Observation) -> SourceRead {
        SourceRead {
            authority,
            coverage: SourceCoverage::Complete,
            observations: vec![observation],
            correlated_events: ["corr-1".into()].into_iter().collect(),
        }
    }

    fn evidence() -> CombinedEvidence {
        CombinedEvidence {
            analyze: Some(AnalyzeCertificate {
                binding: binding(),
                passed: true,
                certificate_id: "analyze-1".into(),
                exit_code: 0,
                document: serde_json::Value::Null,
            }),
            temporal: Some(TemporalResult {
                binding: binding(),
                passed: true,
                trace_id: "run-1".into(),
                exit_code: 0,
                document: serde_json::Value::Null,
            }),
            source_reads: vec![
                read(
                    SourceAuthority::GitHub,
                    observation(SourceAuthority::GitHub, "gh-1", 1),
                ),
                read(
                    SourceAuthority::Linear,
                    observation(SourceAuthority::Linear, "lin-1", 1),
                ),
                read(
                    SourceAuthority::Relay,
                    observation(SourceAuthority::Relay, "relay-1", 1),
                ),
                read(
                    SourceAuthority::Ci,
                    observation(SourceAuthority::Ci, "ci-1", 1),
                ),
            ],
            request_binding_verified: true,
            complete_empty: false,
        }
    }

    const SOURCES: [SourceAuthority; 4] = [
        SourceAuthority::GitHub,
        SourceAuthority::Linear,
        SourceAuthority::Relay,
        SourceAuthority::Ci,
    ];

    struct NoopEncoder;

    impl NativeRequestEncoder for NoopEncoder {
        fn encode(
            &self,
            _binding: &EvidenceBinding,
            _observations: &[Observation],
        ) -> Result<EncodedNativeRequests, String> {
            Err("empty event set must skip request construction".into())
        }
    }

    #[test]
    fn all_source_boundaries_preserve_source_event_actor_and_claim_kind() {
        let record = evidence();
        for (index, source) in SOURCES.iter().enumerate() {
            let observation = &record.source_reads[index].observations[0];
            assert_eq!(observation.event.authority, *source);
            assert_eq!(observation.binding, binding());
            assert_ne!(observation.claim.kind, ClaimKind::Other);
        }
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).qualification,
            Qualification::Accepted
        );
    }

    #[test]
    fn source_claim_kinds_keep_their_distinct_authorities() {
        for kind in [
            ClaimKind::Review,
            ClaimKind::Check,
            ClaimKind::FinalDisposition,
        ] {
            assert!(claim_allowed_by(SourceAuthority::GitHub, kind));
        }
        for kind in [ClaimKind::TicketState, ClaimKind::Assignment] {
            assert!(claim_allowed_by(SourceAuthority::Linear, kind));
        }
        for kind in [
            ClaimKind::Delivery,
            ClaimKind::Receipt,
            ClaimKind::Acknowledgement,
        ] {
            assert!(claim_allowed_by(SourceAuthority::Relay, kind));
        }
        assert!(claim_allowed_by(
            SourceAuthority::Ci,
            ClaimKind::GateOutcome
        ));
        assert!(!claim_allowed_by(SourceAuthority::Ci, ClaimKind::Review));
        assert!(!claim_allowed_by(
            SourceAuthority::Linear,
            ClaimKind::FinalDisposition
        ));
    }

    #[test]
    fn unscoped_relay_reader_reports_unknown_coverage_without_events() {
        let relay = UnboundSource::new(SourceAuthority::Relay)
            .read(&binding())
            .expect("unbound source has no transport error");
        assert_eq!(relay.coverage, SourceCoverage::Unbound);
        assert!(relay.observations.is_empty());
        assert_eq!(relay.authority, SourceAuthority::Relay);
    }

    #[test]
    fn complete_empty_requires_every_required_source_and_skips_temporal_run() {
        let reads: Vec<_> = SOURCES
            .iter()
            .map(|authority| SourceRead {
                authority: *authority,
                coverage: SourceCoverage::Complete,
                observations: Vec::new(),
                correlated_events: BTreeSet::new(),
            })
            .collect();
        let empty = execute_observations(&binding(), &SOURCES, reads, &NoopEncoder)
            .expect("complete-empty does not launch FSL");
        assert_eq!(
            qualify(&binding(), &SOURCES, None, &empty).qualification,
            Qualification::CompleteEmpty
        );
        assert!(empty.temporal.is_none());

        let mut partial = empty.source_reads.clone();
        partial[2].coverage = SourceCoverage::Partial;
        let indeterminate = execute_observations(&binding(), &SOURCES, partial, &NoopEncoder)
            .expect("partial empty scope does not launch FSL");
        assert_eq!(
            qualify(&binding(), &SOURCES, None, &indeterminate).qualification,
            Qualification::Indeterminate
        );
    }

    #[test]
    fn incomplete_or_unavailable_source_is_unknown_not_empty_success() {
        let mut record = evidence();
        record.source_reads[0].coverage = SourceCoverage::Unavailable;
        record.source_reads[0].observations.clear();
        let result = qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record);
        assert_eq!(result.qualification, Qualification::Indeterminate);
        assert_eq!(result.cause, Some(IndeterminateCause::IncompleteCoverage));
    }

    #[test]
    fn revision_and_attempt_mismatches_remain_indeterminate() {
        for alter_revision in [true, false] {
            let mut record = evidence();
            let observed_binding = &mut record.source_reads[0].observations[0].binding;
            if alter_revision {
                observed_binding.revision = "other-rev".into();
            } else {
                observed_binding.attempt = "other-attempt".into();
            }
            assert_eq!(
                qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).qualification,
                Qualification::Indeterminate
            );
        }
    }

    #[test]
    fn actor_mismatch_and_source_order_collision_remain_indeterminate() {
        let mut record = evidence();
        record.source_reads[0].observations[0].claim.actor = Some("another@example.test".into());
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).cause,
            Some(IndeterminateCause::ActorMismatch)
        );

        let mut record = evidence();
        record.source_reads[0].observations[0].order.position = Some(2);
        record.source_reads[0]
            .observations
            .push(observation(SourceAuthority::GitHub, "gh-2", 2));
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).cause,
            Some(IndeterminateCause::OrderingAmbiguous)
        );
    }

    #[test]
    fn same_event_with_conflicting_claims_and_duplicate_sources_are_indeterminate() {
        let mut record = evidence();
        let mut conflicting = observation(SourceAuthority::GitHub, "gh-1", 2);
        conflicting.claim.value = "reject".into();
        record.source_reads[0].observations.push(conflicting);
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).cause,
            Some(IndeterminateCause::EventConflict)
        );

        let mut record = evidence();
        record.source_reads.push(record.source_reads[0].clone());
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).cause,
            Some(IndeterminateCause::DuplicateSource)
        );
    }

    #[test]
    fn protocol_certificate_and_temporal_result_stay_separate_and_both_must_pass() {
        let mut record = evidence();
        record.temporal.as_mut().unwrap().passed = false;
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).qualification,
            Qualification::Rejected
        );
        record.analyze = None;
        assert_eq!(
            qualify(&binding(), &SOURCES, Some("reviewer@example.test"), &record).qualification,
            Qualification::Indeterminate
        );
    }
}
