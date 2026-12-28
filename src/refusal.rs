// SPDX-License-Identifier: AGPL-3.0-or-later
//! The driver's command-level refusals (ADR-011 §2.3, §5; ADR-012 §7.2).
//! AGE-394 (the lifecycle and CLI design) renders them; this module only types
//! them.

use filament_contract_codegen::{
    CheckedFunctionErrorCode, ContractNegotiationError, ContractScalarError, EnvelopeRefusal,
    KaniObligationError, KaniScalarNativeError, KaniScalarNativeErrorClass, KaniUnsupportedReason,
    OracleGenerationError, PackageRequestError, RoutedGenerationError,
};
use filament_contract_model::{
    CheckedNodeId, CheckedPackageIncomplete, CheckedPackageLimit, CheckedPackageRefusal,
    CheckedPackageRefusalCause, CheckedPackageRefusalCode,
};
use filament_exact::NodeKey;
use filament_exact::{CancelCause, Stop};
use filament_semantic_value::catalog::Category;
use filament_semantic_value::catalog::InternalFault;
use filament_semantic_value::provenance::OccurrenceKey;
use fsl_foundation::diagnostic::StageFailure;
use fsl_foundation::stop_record::{StopCause, StopRecord};
use fsl_foundation::{BackendId, Code, EmptyBackendIdentity};
use fsl_package_read::export::ExportRefusal;
use fsl_replay_base::outcome::spine_stage::SpineStage;
use fsl_replay_spine::spine::{BindRefusal, CompileRefusal, RunRefusal};
use fsl_route::RegistrationRefusal;
use ix_trace_rs::implements;

/// Why [`crate::drive`] or [`crate::build_registry`] produced no result.
#[derive(Debug, thiserror::Error)]
pub enum DriverRefusal {
    /// The FSL binding export refused the run as a whole.
    #[error("FSL binding export refused the run: {0:?}")]
    BindingsExport(ExportRefusal),
    /// The FSL binding export stopped under the request's bounds or cancellation.
    #[error("FSL binding export stopped: {0:?}")]
    BindingsStopped(Stop),
    /// A provider manifest supplied FSL's typed empty-identity refusal.
    #[error(transparent)]
    EmptyBackendIdentity(EmptyBackendIdentity),
    /// A linked provider manifest cannot produce an FR-331 descriptor because
    /// it advertises no capabilities. No FSL cause exists for this schema
    /// shape, so the refusal carries only the base catalog code.
    #[error("a linked backend manifest must advertise at least one capability")]
    EmptyLinkedManifestAdvertisements,
    /// A provider manifest did not register. Every refusal, ordered by
    /// backend identity.
    #[error("{} backend registration(s) refused", .0.len())]
    Registration(Vec<RegistrationRefusal>),
    /// S1 to S4, or the E4 emitter, refused the unit.
    #[error("{0}")]
    Compile(Box<CompileRefusal>),
    /// A FSL scalar call used for occurrence binding refused unchanged.
    #[error(transparent)]
    ScalarCall(Box<RunRefusal>),
    /// FSL's exact evidence builder refused while preparing IR's one reader call.
    #[error(transparent)]
    FslAdmissionEvidence(Box<RunRefusal>),
    /// FSL refused to bind a call to the selected scalar occurrence.
    #[error(transparent)]
    ScalarBinding(BindRefusal),
    /// CG's paired proof/native runner refused or faulted with its stable
    /// classification, retained without conversion.
    #[error(transparent)]
    ScalarNative(KaniScalarNativeError),
    /// CG's tractability decider refused the routed scalar harness before the paired
    /// proof/native runner would launch Kani (CG FR-056-AC-15). CG's
    /// `UnsupportedObligation::V2ClauseNotTractable` is retained unchanged.
    #[error("{harness_path} is a measured not-tractable Kani form: {refusal:?}")]
    ScalarNotTractable {
        /// The generated artifact path of the refused harness.
        harness_path: String,
        /// CG's typed refusal.
        refusal: Box<filament_contract_codegen::UnsupportedObligation>,
    },
    /// CG found matching historical `not_tractable` evidence after the decider chose Run.
    #[error(
        "{harness_path} is blocked by stale tractability evidence: {evidence:?} (current generator {current_generator_version}, kernel {current_kernel_version})"
    )]
    ScalarStaleTractabilityEvidence {
        /// The generated artifact path of the blocked harness.
        harness_path: String,
        /// CG's historical row and matched operation/width.
        evidence: filament_contract_codegen::StaleNotTractable,
        /// CG's current generator version.
        current_generator_version: String,
        /// CG's current kernel version.
        current_kernel_version: u32,
    },
    /// FSL stopped a lifecycle stage because the caller cancelled its handle.
    #[error("FSL {stage:?} lifecycle cancelled: {cause:?}")]
    Cancelled {
        /// The FSL lifecycle stage that stopped.
        stage: SpineStage,
        /// The caller's cancellation cause, unchanged.
        cause: CancelCause,
    },
    /// FSL's lifecycle stage stopped on a bounded kernel cause.
    #[error("FSL {stage:?} lifecycle stopped: {stop:?}")]
    CompileStopped {
        /// The FSL lifecycle stage that stopped.
        stage: SpineStage,
        /// The original value, storage or semantic stop.
        stop: Stop,
    },
    /// MD-2: a registered `BackendId` has no CG backend kind. Every
    /// unconverted id, in bytewise order. Raised before any negotiation.
    #[error("invalid_capability/unknown-backend: no CG backend kind for {}", join(.backends))]
    UnknownBackend {
        /// Each unconverted `BackendId`, in bytewise order.
        backends: Vec<BackendId>,
    },
    /// CG refused the whole FR-331 envelope before settling any item.
    #[error("{}", envelope_message(.0))]
    Envelope(Box<EnvelopeRefusal>),
    /// CG's ContractPackage reader stopped; its source projection and the
    /// constructed FR-272 diagnostic are retained together.
    #[error("{}", envelope_message(.0.source()))]
    PackageRead(Box<PackageReadFailure>),
    /// CG refused the admitted package and complete positions built by the
    /// driver from that same package. This is an internal join fault at
    /// negotiation, not a caller request refusal.
    #[error("CG package negotiation refused: {0:?}")]
    PackageNegotiation(PackageRequestError),
    /// E5: the owner catalog could not be acquired; the package is not malformed.
    #[error(transparent)]
    HandoffCatalogUnavailable(filament_contract_model::CatalogReadError),
    /// E5: IR's reader stopped at one of its limits.
    #[error("IR's checked-package reader reached its {:?} limit", .0.limit_kind)]
    HandoffLimit(CheckedPackageIncomplete),
    /// E5: IR bounded execution stopped with its original owner record.
    #[error("IR's checked-package reader stopped: {0:?}")]
    HandoffStopped(Stop),
    /// E7's exact IR contract-package lowering reached its retained bound.
    #[error("IR contract lowering reached its {limit_kind:?} limit ({consumed} over {limit})")]
    LoweringLimit {
        /// The limit that stopped package lowering.
        limit_kind: CheckedPackageLimit,
        /// The configured ceiling.
        limit: u64,
        /// The canonical byte count needed at the failed read.
        consumed: u64,
    },
    /// E7: bounded Contract IR lowering stopped with its original owner record.
    #[error("IR contract lowering stopped: {0:?}")]
    LoweringStopped(Stop),
    /// E7: a package item stopped with the common FR-286 stop record.
    #[error("package item stopped: {0:?}")]
    PackageItemStopped(Box<StopRecord>),
    /// CG generation refused the routed items as a whole.
    #[error("CG generation refused the routed items: {}", generation_message(.0))]
    Generation(RoutedGenerationError),
    /// A linked provider's admitted manifest could not be encoded canonically.
    #[error("linked provider manifest could not be encoded: {0}")]
    ManifestEncoding(filament_canonical::Error),
    /// An upstream answer broke an invariant the driver relies on. Not a
    /// refusal of the input.
    #[error("internal fault: {0}")]
    Fault(DriverFault),
}

/// A violated invariant between the driver and an upstream crate.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DriverFault {
    /// A frame replay was detached from its original admitted request.
    #[error("frame replay selection does not match the retained request")]
    FrameReplayAssociation,
    /// FSL's export did not return one result for each driver-built key.
    #[error("binding export returned {returned} results for {requested} items")]
    ExportCount {
        /// Number of driver-built keys submitted.
        requested: usize,
        /// Number of per-item export results returned.
        returned: usize,
    },
    /// FSL's export said a driver-built key names no requirement record.
    #[error("binding export did not recognize driver item {item:?}")]
    ExportUnknownItem {
        /// The exact occurrence the export could not match.
        item: OccurrenceKey,
    },
    /// FSL's typed lifecycle reported a broken invariant.
    #[error("FSL {stage:?} spine fault: {fault:?}")]
    Spine {
        /// The typed lifecycle operation where the failure surfaced.
        stage: SpineStage,
        /// FSL's stable fault details.
        fault: InternalFault,
    },
    /// Negotiation returned a different number of settlements, or one out
    /// of request order.
    #[error(
        "negotiation settled {settled} item(s) out of order or count for {requested} requested"
    )]
    SettlementCount {
        /// Items requested.
        requested: usize,
        /// Settlements returned.
        settled: usize,
    },
    /// CG found a repeated manifest identity that the driver's registry
    /// construction should have prevented.
    #[error("CG negotiation manifest repeats backend identity `{identity}`")]
    ManifestRepeatsBackendIdentity {
        /// The bytewise-first repeated identity from CG's typed refusal.
        identity: String,
    },
    /// FR-330's ContractPackage reader cannot stop at Diagnostics.
    #[error("CG ContractPackage reader reported the unreachable Diagnostics limit kind")]
    PackageReadDiagnostics(filament_contract_codegen::ContractPackageIncompleteProjection),
    /// An item settled `supported` by a backend outside its candidate set.
    #[error(
        "request item {request_index} settled supported by `{backend}`, not one of its candidates"
    )]
    SupportedOutsideCandidates {
        /// The item's request index.
        request_index: usize,
        /// The backend negotiation named.
        backend: String,
    },
    /// A capability label FSL spells has no member in CG's vocabulary.
    #[error("CG's capability vocabulary has no `{label}`")]
    VocabularyMismatch {
        /// The FSL wire label.
        label: String,
    },
    /// Routing returned a different number of targets than it was given
    /// dispositions, or no target for a `supported` item.
    #[error(
        "routing returned no usable target for a supported item, or routed an item outside the request"
    )]
    RoutingTarget,
    /// IR's reader refused the bytes FSL's E4 emitter just wrote.
    #[error("IR refused the emitted checked package: {:?}", .0.code)]
    HandoffRefused(Box<CheckedPackageRefusal>),
    /// FSL admitted a linked manifest whose advertised pair was incomplete.
    #[error("FSL admitted a linked manifest with an incomplete advertised pair")]
    AdmittedManifestMissingLabel,
    /// A registered descriptor has no retained FR-331 manifest source.
    #[error("registered descriptor has no retained manifest source")]
    AdmittedManifestMissing,
    /// A routed item names a node the checked package does not hold.
    /// Every item's node comes from `CheckedPackage::graph().requirements()`,
    /// and `checked` is IR's own admission of the bytes that same package
    /// emitted -- so this can only happen if E4
    /// emitted, or E5 admitted, a graph missing a node FSL's own requirement
    /// record names. Not a caller input: no request the driver builds from
    /// `items_from_requirements` can name a node outside its own package.
    #[error(
        "request item {request_index} names node {node:?}, which the checked package does not hold"
    )]
    UnknownNode {
        /// The item's request index.
        request_index: usize,
        /// The node the item names.
        node: NodeKey,
    },
    /// A node key maps to multiple typed identities in the admitted
    /// package, so the driver cannot choose one without guessing.
    #[error(
        "request item {request_index} names node {node:?}, which maps to multiple checked node identities"
    )]
    AmbiguousNode {
        /// The item's request index.
        request_index: usize,
        /// The node whose identity is ambiguous.
        node: NodeKey,
    },
    /// A FSL occurrence role is outside IR's closed occurrence vocabulary.
    #[error("FSL occurrence role `{role}` has no IR occurrence role")]
    UnknownOccurrenceRole {
        /// The exact FSL role spelling.
        role: String,
    },
    /// IR lowering did not return a package despite having no typed limit result.
    #[error("IR lowering returned no contract package and no limit record")]
    ContractLoweringIncomplete,
    /// FSL holds no `value-validity` record at the occurrence of an item
    /// negotiation routed to Kani (FR-020). The driver never substitutes
    /// another record for it.
    #[error(
        "request item {request_index} has no value-validity requirement record at {occurrence:?}"
    )]
    RequirementRecordAbsent {
        /// The routed item's request index.
        request_index: usize,
        /// The item's FSL occurrence key.
        occurrence: OccurrenceKey,
    },
    /// A `value-validity` record of the compiled package does not project
    /// into the admitted package's frame (FR-020).
    #[error("requirement record {occurrence:?} does not project: {cause}")]
    RequirementRecordUnresolved {
        /// The record's FSL occurrence key.
        occurrence: OccurrenceKey,
        /// Why the record does not project.
        cause: RequirementRecordUnresolvedCause,
    },
    /// CG's receipt does not consistently attest the request's original
    /// scalar limits.
    #[error("CG's native receipt does not attest the retained value limits")]
    NativeExecutionLimitsMismatch,
    /// A receipt failed the driver's artifact identity or retained-byte check.
    #[error("CG's native receipt failed the retained artifact identity check")]
    NativeReceiptMismatch,
}

/// Why a package requirement record does not project into the admitted
/// package (FR-020). It carries the node and role payloads of the
/// request-indexed [`DriverFault`] variants without a request index, which a
/// package record lacks.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RequirementRecordUnresolvedCause {
    /// A node of the record is not in the admitted package.
    #[error("node {node:?} is not in the checked package")]
    UnknownNode {
        /// The node the record names.
        node: NodeKey,
    },
    /// A node of the record maps to several checked node identities.
    #[error("node {node:?} maps to multiple checked node identities")]
    AmbiguousNode {
        /// The node whose identity is ambiguous.
        node: NodeKey,
    },
    /// The record's occurrence role is outside IR's occurrence vocabulary.
    #[error("occurrence role `{role}` has no IR occurrence role")]
    UnknownOccurrenceRole {
        /// The exact FSL role spelling.
        role: String,
    },
}

impl From<EnvelopeRefusal> for DriverRefusal {
    fn from(refusal: EnvelopeRefusal) -> Self {
        Self::from(Box::new(refusal))
    }
}

impl From<Box<EnvelopeRefusal>> for DriverRefusal {
    #[implements("FR-001-AC-22")]
    fn from(refusal: Box<EnvelopeRefusal>) -> Self {
        match refusal.as_ref() {
            EnvelopeRefusal::ContractPackageReadIncomplete { incomplete }
                if incomplete.limit_kind == CheckedPackageLimit::Diagnostics =>
            {
                Self::Fault(DriverFault::PackageReadDiagnostics(incomplete.clone()))
            }
            EnvelopeRefusal::ManifestRepeatsBackendIdentity { identity } => {
                Self::Fault(DriverFault::ManifestRepeatsBackendIdentity {
                    identity: identity.clone(),
                })
            }
            EnvelopeRefusal::ContractPackageReadRefused { refusal: source } => {
                let diagnostic = PackageReadDiagnostic {
                    code: package_read_refusal_code(source.code),
                    cause: source.cause.map(package_read_refusal_cause),
                    location: source
                        .loci
                        .first()
                        .and_then(|locus| locus.path.as_ref())
                        .map(|path| PackageReadLocation::JsonPath(path.as_str().to_owned())),
                    locus: source.locus.clone(),
                    limit: None,
                };
                Self::PackageRead(Box::new(PackageReadFailure {
                    source: *refusal,
                    diagnostic,
                }))
            }
            EnvelopeRefusal::ContractPackageReadIncomplete { incomplete } => {
                let Some((cause, setting)) = package_read_limit_mapping(incomplete.limit_kind)
                else {
                    return Self::Fault(DriverFault::PackageReadDiagnostics(incomplete.clone()));
                };
                let path = if incomplete.limit_kind == CheckedPackageLimit::Bytes {
                    None
                } else {
                    incomplete.path.clone()
                };
                let diagnostic = PackageReadDiagnostic {
                    code: Code::StageLimitExceeded.as_str(),
                    cause: Some(cause),
                    location: path.clone().map(PackageReadLocation::JsonPath),
                    locus: None,
                    limit: Some(PackageReadLimit {
                        cause,
                        setting,
                        bound: incomplete.limit,
                        actual: incomplete.consumed,
                        path,
                    }),
                };
                Self::PackageRead(Box::new(PackageReadFailure {
                    source: *refusal,
                    diagnostic,
                }))
            }
            _ => Self::Envelope(refusal),
        }
    }
}

impl DriverRefusal {
    #[implements("FR-001-AC-22")]
    fn envelope_refusal(&self) -> Option<&EnvelopeRefusal> {
        match self {
            Self::Envelope(refusal) => Some(refusal.as_ref()),
            Self::PackageRead(failure) => Some(failure.source()),
            _ => None,
        }
    }
}

impl From<ContractNegotiationError> for DriverRefusal {
    fn from(error: ContractNegotiationError) -> Self {
        match error {
            ContractNegotiationError::Envelope(refusal) => Self::from(refusal),
            ContractNegotiationError::Package(refusal) => Self::PackageNegotiation(refusal),
            ContractNegotiationError::EnvelopeItemCount {
                requested,
                supplied,
            } => Self::Fault(DriverFault::SettlementCount {
                requested,
                settled: supplied,
            }),
        }
    }
}

/// The step a [`DriverRefusal`] comes from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriverStage {
    /// FSL's binding export, after the checked-package handoff.
    BindingsExport,
    /// Building the registry from provider manifests.
    Registry,
    /// A spine stage, S1 to the E4 emitter.
    Compile(SpineStage),
    /// The pre-negotiation `BackendId` conversion.
    Conversion,
    /// E7 negotiation.
    Negotiation,
    /// CG's FR-330 ContractPackage reader.
    PackageRead,
    /// The routing step after negotiation.
    Routing,
    /// E5: IR's read of the emitted package.
    Handoff,
    /// CG generation for the routed items.
    Generation,
    /// Native execution or receipt verification for a routed scalar.
    Replay,
}

/// The terminal outcome kind a refusal maps to (ADR-011 §2.3, §5): input
/// refusal, limit, cancellation incompletion and internal fault remain
/// distinct.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutcomeKind {
    /// The input was refused.
    Refused,
    /// A stage reached one of its limits.
    Limit,
    /// A caller cancellation stopped a lifecycle operation. Use
    /// [`DriverRefusal::fsl_category`] for FSL's broader incomplete category.
    Cancelled,
    /// An internal invariant was violated.
    Fault,
}

/// The FR-272 projection for a CG ContractPackage read limit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageReadLimit {
    /// The FR-272 cause tag.
    pub cause: &'static str,
    /// The `CheckedPackageReadLimits` member that supplied the bound.
    pub setting: &'static str,
    /// The caller-selected limit.
    pub bound: u64,
    /// The first denied count or encoded byte count.
    pub actual: u64,
    /// The CG reader's JSON path, absent for byte limits.
    pub path: Option<String>,
}

/// The FR-274 location of a ContractPackage reader diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PackageReadLocation {
    /// A JSON field or index path, unchanged from CG's reader projection.
    JsonPath(String),
}

/// The FR-272 diagnostic constructed when CG's ContractPackage reader stops.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageReadDiagnostic {
    code: &'static str,
    cause: Option<&'static str>,
    location: Option<PackageReadLocation>,
    locus: Option<CheckedNodeId>,
    limit: Option<PackageReadLimit>,
}

impl PackageReadDiagnostic {
    /// The FR-271 catalog code.
    pub fn code(&self) -> &'static str {
        self.code
    }
    /// The FR-272 cause tag, when the reader supplied one.
    pub fn cause(&self) -> Option<&'static str> {
        self.cause
    }
    /// The FR-272 category.
    pub fn category(&self) -> Category {
        if self.limit.is_some() {
            Category::Incomplete
        } else {
            Category::Refusal
        }
    }
    /// The driver's terminal outcome kind.
    pub fn kind(&self) -> OutcomeKind {
        if self.limit.is_some() {
            OutcomeKind::Limit
        } else {
            OutcomeKind::Refused
        }
    }
    /// The fixed driver stage of this diagnostic.
    pub fn stage(&self) -> DriverStage {
        DriverStage::PackageRead
    }
    /// The FR-274 location, absent when CG supplied no path.
    pub fn location(&self) -> Option<&PackageReadLocation> {
        self.location.as_ref()
    }
    /// The typed CG node locus, when the reader supplied one.
    pub fn locus(&self) -> Option<&CheckedNodeId> {
        self.locus.as_ref()
    }
    /// The mapped FR-272 limit fields, when this diagnostic is incomplete.
    pub fn limit(&self) -> Option<&PackageReadLimit> {
        self.limit.as_ref()
    }
}

/// A reader stop retains CG's original typed source and its emitted diagnostic.
#[derive(Debug)]
pub struct PackageReadFailure {
    source: EnvelopeRefusal,
    diagnostic: PackageReadDiagnostic,
}

impl PackageReadFailure {
    /// The unchanged CG reader refusal or incomplete projection.
    pub fn source(&self) -> &EnvelopeRefusal {
        &self.source
    }
    /// The FR-272 diagnostic made at the driver boundary.
    pub fn diagnostic(&self) -> &PackageReadDiagnostic {
        &self.diagnostic
    }
}

impl DriverRefusal {
    /// A FSL-owned category carried without translation by a typed refusal.
    #[implements("FR-001-AC-22")]
    pub fn fsl_category(&self) -> Option<Category> {
        match self {
            Self::EmptyBackendIdentity(refusal) => Some(refusal.category()),
            Self::EmptyLinkedManifestAdvertisements => Some(Category::Refusal),
            Self::ScalarCall(refusal) => Some(refusal.category()),
            Self::FslAdmissionEvidence(refusal) => Some(refusal.category()),
            Self::ScalarBinding(refusal) => Some(refusal.code().category()),
            Self::BindingsStopped(Stop::Cancelled { cause }) => {
                let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                    StageFailure::Cancelled(*cause);
                Some(failure.category())
            }
            Self::BindingsStopped(_) => Some(Category::Incomplete),
            Self::HandoffCatalogUnavailable(_) => Some(Category::InternalFailure),
            Self::HandoffStopped(Stop::Cancelled { cause }) => {
                let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                    StageFailure::Cancelled(*cause);
                Some(failure.category())
            }
            Self::HandoffStopped(_) => Some(Category::Incomplete),
            Self::LoweringStopped(Stop::Cancelled { cause }) => {
                let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                    StageFailure::Cancelled(*cause);
                Some(failure.category())
            }
            Self::LoweringStopped(_) => Some(Category::Incomplete),
            Self::PackageItemStopped(record) => match record_cancel_cause(record) {
                Some(cause) => {
                    let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                        StageFailure::Cancelled(cause);
                    Some(failure.category())
                }
                None => Some(Category::Incomplete),
            },
            Self::PackageRead(failure) => Some(failure.diagnostic().category()),
            Self::Envelope(refusal) => match refusal.as_ref() {
                EnvelopeRefusal::ScalarPreflightStopped { stop }
                | EnvelopeRefusal::ValueClausePreflightStopped { stop }
                | EnvelopeRefusal::ContractPackageReadStopped { stop } => match stop {
                    Stop::Cancelled { cause } => {
                        let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                            StageFailure::Cancelled(*cause);
                        Some(failure.category())
                    }
                    _ => Some(Category::Incomplete),
                },
                EnvelopeRefusal::ContractPackageCatalogUnavailable { .. } => {
                    Some(Category::InternalFailure)
                }
                EnvelopeRefusal::ScalarGraphRefused
                | EnvelopeRefusal::ContractPackageReadRefused { .. } => Some(Category::Refusal),
                EnvelopeRefusal::ContractPackageReadIncomplete { incomplete } => Some(
                    if incomplete.limit_kind == CheckedPackageLimit::Diagnostics {
                        Category::InternalFailure
                    } else {
                        Category::Incomplete
                    },
                ),
                _ => None,
            },
            Self::Generation(error) => match error {
                RoutedGenerationError::Stopped(stop)
                | RoutedGenerationError::Package(PackageRequestError::Stopped(stop)) => {
                    match stop {
                        Stop::Cancelled { cause } => {
                            let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                                StageFailure::Cancelled(*cause);
                            Some(failure.category())
                        }
                        _ => Some(Category::Incomplete),
                    }
                }
                RoutedGenerationError::Kani(KaniObligationError::Stopped(stop)) => match stop {
                    Stop::Cancelled { cause } => {
                        let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                            StageFailure::Cancelled(*cause);
                        Some(failure.category())
                    }
                    _ => Some(Category::Incomplete),
                },
                RoutedGenerationError::Kani(KaniObligationError::CheckedSelectionAllocation {
                    ..
                }) => Some(Category::Incomplete),
                RoutedGenerationError::Kani(KaniObligationError::CheckedGraphRefused) => {
                    Some(Category::Refusal)
                }
                RoutedGenerationError::ContractScalar(inner) => match inner.as_ref() {
                    ContractScalarError::Oracle(
                        OracleGenerationError::Stopped(stop)
                        | OracleGenerationError::KaniReaderStopped(stop),
                    ) => match stop {
                        Stop::Cancelled { cause } => {
                            let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                                StageFailure::Cancelled(*cause);
                            Some(failure.category())
                        }
                        _ => Some(Category::Incomplete),
                    },
                    ContractScalarError::Oracle(OracleGenerationError::ReaderBoundsExceeded) => {
                        Some(Category::Incomplete)
                    }
                    _ => None,
                },
                _ => None,
            },
            Self::Cancelled { cause, .. } => {
                // `StageFailure::Cancelled` has a category independent of
                // its refusal payload. `LimitExceeded` satisfies the generic
                // catalog bound without inventing a driver cancellation map.
                let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                    StageFailure::Cancelled(*cause);
                Some(failure.category())
            }
            Self::CompileStopped {
                stop: Stop::Cancelled { cause },
                ..
            } => {
                let failure: StageFailure<fsl_foundation::diagnostic::LimitExceeded> =
                    StageFailure::Cancelled(*cause);
                Some(failure.category())
            }
            Self::CompileStopped { .. } => Some(Category::Incomplete),
            _ => None,
        }
    }

    /// The catalog code, rendered `code` or `code/cause`.
    ///
    /// For [`DriverRefusal::Registration`] this is the first refusal's code
    /// in identity order; each refusal in the vector
    /// carries its own `catalog_code()`.
    #[implements("FR-001-AC-22", "FR-009-AC-26")]
    pub fn code(&self) -> String {
        match self {
            Self::BindingsExport(refusal) => refusal.code().as_str().to_owned(),
            Self::BindingsStopped(stop) => bounded_stop_code(stop).as_str().to_owned(),
            Self::EmptyBackendIdentity(refusal) => refusal.code().as_str().to_owned(),
            Self::EmptyLinkedManifestAdvertisements => "invalid_capability".to_owned(),
            Self::Cancelled { .. } => Code::Cancelled.as_str().to_owned(),
            Self::CompileStopped { stop, .. } => bounded_stop_code(stop).as_str().to_owned(),
            Self::Registration(refusals) => refusals.first().map_or_else(
                || "invalid_capability".to_owned(),
                |refusal| refusal.catalog_code().to_string(),
            ),
            Self::Compile(refusal) => compile_code(refusal),
            Self::ScalarCall(refusal) => refusal.code().as_str().to_owned(),
            Self::FslAdmissionEvidence(refusal) => refusal.code().as_str().to_owned(),
            Self::ScalarBinding(refusal) => {
                let code = refusal.code().as_str();
                match refusal.cause() {
                    Some(cause) => format!("{code}/{cause}"),
                    None => code.to_owned(),
                }
            }
            Self::ScalarNative(error) => error.code().to_owned(),
            Self::ScalarNotTractable { .. } => {
                "unsupported_obligation/v2-clause-not-tractable".to_owned()
            }
            Self::ScalarStaleTractabilityEvidence { .. } => {
                Code::StaleDependency.as_str().to_owned()
            }
            Self::UnknownBackend { .. } => "invalid_capability/unknown-backend".to_owned(),
            Self::PackageRead(failure) => failure.diagnostic().code().to_owned(),
            Self::Envelope(refusal) => match refusal.as_ref() {
                EnvelopeRefusal::ScalarPreflightStopped { stop }
                | EnvelopeRefusal::ValueClausePreflightStopped { stop }
                | EnvelopeRefusal::ContractPackageReadStopped { stop } => {
                    bounded_stop_code(stop).as_str().to_owned()
                }
                EnvelopeRefusal::ContractPackageCatalogUnavailable { .. } => {
                    Code::RuntimeInvariant.as_str().to_owned()
                }
                EnvelopeRefusal::InvalidCapability { cause, .. } => {
                    format!("invalid_capability/{cause}")
                }
                EnvelopeRefusal::ManifestRepeatsBackendIdentity { .. } => {
                    Code::RuntimeInvariant.as_str().to_owned()
                }
                EnvelopeRefusal::ContractPackageReadRefused { refusal } => {
                    package_read_refusal_code(refusal.code).to_owned()
                }
                EnvelopeRefusal::ScalarGraphRefused => Code::InvalidPackage.as_str().to_owned(),
                EnvelopeRefusal::ContractPackageReadIncomplete { incomplete }
                    if incomplete.limit_kind == CheckedPackageLimit::Diagnostics =>
                {
                    Code::RuntimeInvariant.as_str().to_owned()
                }
                EnvelopeRefusal::ContractPackageReadIncomplete { .. } => {
                    Code::StageLimitExceeded.as_str().to_owned()
                }
            },
            Self::Fault(DriverFault::PackageReadDiagnostics(_)) => {
                Code::RuntimeInvariant.as_str().to_owned()
            }
            Self::PackageNegotiation(_) => Code::RuntimeInvariant.as_str().to_owned(),
            Self::HandoffCatalogUnavailable(_) => Code::RuntimeInvariant.as_str().to_owned(),
            Self::HandoffLimit(_) => Code::StageLimitExceeded.as_str().to_owned(),
            Self::HandoffStopped(stop) => bounded_stop_code(stop).as_str().to_owned(),
            Self::LoweringStopped(stop) => bounded_stop_code(stop).as_str().to_owned(),
            Self::PackageItemStopped(record) => record_stop_code(record).as_str().to_owned(),
            Self::LoweringLimit { .. } => Code::ResourceExhausted.as_str().to_owned(),
            Self::Generation(error) => generation_code(error).as_str().to_owned(),
            Self::ManifestEncoding(error) if manifest_encoding_exhausted(error) => {
                Code::ResourceExhausted.as_str().to_owned()
            }
            Self::ManifestEncoding(_) => Code::RuntimeInvariant.as_str().to_owned(),
            Self::Fault(_) => Code::RuntimeInvariant.as_str().to_owned(),
        }
    }

    /// The step that refused.
    #[implements("FR-001-AC-22", "FR-009-AC-26")]
    pub fn stage(&self) -> DriverStage {
        match self {
            Self::BindingsExport(_) | Self::Fault(DriverFault::ExportCount { .. }) => {
                DriverStage::BindingsExport
            }
            Self::BindingsStopped(_) => DriverStage::BindingsExport,
            Self::Fault(DriverFault::ExportUnknownItem { .. }) => DriverStage::Handoff,
            Self::EmptyBackendIdentity(_) => DriverStage::Registry,
            Self::EmptyLinkedManifestAdvertisements => DriverStage::Registry,
            Self::Registration(_) => DriverStage::Registry,
            Self::ManifestEncoding(_)
            | Self::Fault(
                DriverFault::AdmittedManifestMissingLabel | DriverFault::AdmittedManifestMissing,
            ) => DriverStage::Registry,
            Self::Compile(refusal) => DriverStage::Compile(refusal.stage()),
            Self::FslAdmissionEvidence(_) => DriverStage::Handoff,
            Self::ScalarCall(_)
            | Self::ScalarBinding(_)
            | Self::ScalarNative(_)
            | Self::ScalarNotTractable { .. }
            | Self::ScalarStaleTractabilityEvidence { .. } => DriverStage::Replay,
            Self::Cancelled { stage, .. } => DriverStage::Compile(*stage),
            Self::CompileStopped { stage, .. } => DriverStage::Compile(*stage),
            Self::UnknownBackend { .. } | Self::Fault(DriverFault::VocabularyMismatch { .. }) => {
                DriverStage::Conversion
            }
            Self::PackageRead(_) => DriverStage::PackageRead,
            Self::Envelope(refusal) => match refusal.as_ref() {
                EnvelopeRefusal::ScalarPreflightStopped { .. }
                | EnvelopeRefusal::ValueClausePreflightStopped { .. } => DriverStage::Generation,
                EnvelopeRefusal::InvalidCapability { .. }
                | EnvelopeRefusal::ManifestRepeatsBackendIdentity { .. } => {
                    DriverStage::Negotiation
                }
                EnvelopeRefusal::ScalarGraphRefused => DriverStage::PackageRead,
                EnvelopeRefusal::ContractPackageCatalogUnavailable { .. }
                | EnvelopeRefusal::ContractPackageReadRefused { .. }
                | EnvelopeRefusal::ContractPackageReadStopped { .. }
                | EnvelopeRefusal::ContractPackageReadIncomplete { .. } => DriverStage::PackageRead,
            },
            Self::Fault(DriverFault::PackageReadDiagnostics(_)) => DriverStage::PackageRead,
            Self::PackageNegotiation(_) => DriverStage::Negotiation,
            Self::Fault(DriverFault::RoutingTarget) => DriverStage::Routing,
            Self::Fault(
                DriverFault::NativeExecutionLimitsMismatch
                | DriverFault::NativeReceiptMismatch
                | DriverFault::FrameReplayAssociation,
            ) => DriverStage::Replay,
            Self::Fault(DriverFault::Spine { stage, .. }) => DriverStage::Compile(*stage),
            Self::HandoffCatalogUnavailable(_)
            | Self::HandoffLimit(_)
            | Self::HandoffStopped(_)
            | Self::Fault(DriverFault::HandoffRefused(_)) => DriverStage::Handoff,
            Self::Generation(_)
            | Self::LoweringLimit { .. }
            | Self::LoweringStopped(_)
            | Self::PackageItemStopped(_)
            | Self::Fault(DriverFault::UnknownNode { .. } | DriverFault::AmbiguousNode { .. }) => {
                DriverStage::Generation
            }
            Self::Fault(
                DriverFault::UnknownOccurrenceRole { .. }
                | DriverFault::ContractLoweringIncomplete
                | DriverFault::RequirementRecordAbsent { .. }
                | DriverFault::RequirementRecordUnresolved { .. },
            ) => DriverStage::Generation,
            Self::Fault(
                DriverFault::ManifestRepeatsBackendIdentity { .. }
                | DriverFault::SettlementCount { .. }
                | DriverFault::SupportedOutsideCandidates { .. },
            ) => DriverStage::Negotiation,
        }
    }

    /// The outcome kind this refusal settles.
    #[implements("FR-001-AC-22", "FR-009-AC-26")]
    pub fn kind(&self) -> OutcomeKind {
        match self {
            Self::BindingsExport(ExportRefusal::Fault(_)) => OutcomeKind::Fault,
            Self::BindingsExport(_) => OutcomeKind::Refused,
            Self::BindingsStopped(Stop::Cancelled { .. }) => OutcomeKind::Cancelled,
            Self::BindingsStopped(Stop::ValueLimit { .. } | Stop::Physical(_)) => {
                OutcomeKind::Limit
            }
            Self::BindingsStopped(Stop::Semantic(_)) => OutcomeKind::Refused,
            Self::EmptyBackendIdentity(_) => OutcomeKind::Refused,
            Self::EmptyLinkedManifestAdvertisements => OutcomeKind::Refused,
            Self::Cancelled { .. } => OutcomeKind::Cancelled,
            Self::CompileStopped { stop, .. } => match bounded_stop_code(stop) {
                Code::Cancelled => OutcomeKind::Cancelled,
                Code::StageLimitExceeded | Code::ResourceExhausted => OutcomeKind::Limit,
                _ => OutcomeKind::Refused,
            },
            Self::ScalarCall(refusal) => outcome_kind_for_fsl(refusal.category()),
            Self::FslAdmissionEvidence(refusal) => outcome_kind_for_fsl(refusal.category()),
            Self::ScalarBinding(refusal) => outcome_kind_for_fsl(refusal.code().category()),
            Self::PackageRead(failure) => failure.diagnostic().kind(),
            Self::Envelope(refusal) => match refusal.as_ref() {
                EnvelopeRefusal::ScalarPreflightStopped { stop }
                | EnvelopeRefusal::ValueClausePreflightStopped { stop }
                | EnvelopeRefusal::ContractPackageReadStopped { stop } => {
                    match bounded_stop_code(stop) {
                        Code::Cancelled => OutcomeKind::Cancelled,
                        Code::StageLimitExceeded | Code::ResourceExhausted => OutcomeKind::Limit,
                        _ => OutcomeKind::Refused,
                    }
                }
                EnvelopeRefusal::ContractPackageCatalogUnavailable { .. } => OutcomeKind::Fault,
                EnvelopeRefusal::ContractPackageReadRefused { .. } => OutcomeKind::Refused,
                EnvelopeRefusal::ContractPackageReadIncomplete { incomplete }
                    if incomplete.limit_kind == CheckedPackageLimit::Diagnostics =>
                {
                    OutcomeKind::Fault
                }
                EnvelopeRefusal::ContractPackageReadIncomplete { .. } => OutcomeKind::Limit,
                EnvelopeRefusal::ManifestRepeatsBackendIdentity { .. } => OutcomeKind::Fault,
                EnvelopeRefusal::InvalidCapability { .. } => OutcomeKind::Refused,
                EnvelopeRefusal::ScalarGraphRefused => OutcomeKind::Refused,
            },
            Self::Fault(DriverFault::PackageReadDiagnostics(_)) | Self::PackageNegotiation(_) => {
                OutcomeKind::Fault
            }
            Self::ScalarNotTractable { .. } | Self::ScalarStaleTractabilityEvidence { .. } => {
                OutcomeKind::Refused
            }
            Self::ScalarNative(error) => match error.class() {
                KaniScalarNativeErrorClass::CompletionRefusal => OutcomeKind::Refused,
                KaniScalarNativeErrorClass::EnvironmentFault => OutcomeKind::Fault,
            },
            Self::Compile(refusal) if refusal.code() == Code::StageLimitExceeded => {
                OutcomeKind::Limit
            }
            Self::HandoffCatalogUnavailable(_) => OutcomeKind::Fault,
            Self::HandoffLimit(_) => OutcomeKind::Limit,
            Self::HandoffStopped(stop) => match bounded_stop_code(stop) {
                Code::Cancelled => OutcomeKind::Cancelled,
                Code::StageLimitExceeded | Code::ResourceExhausted => OutcomeKind::Limit,
                _ => OutcomeKind::Refused,
            },
            Self::LoweringStopped(stop) => match bounded_stop_code(stop) {
                Code::Cancelled => OutcomeKind::Cancelled,
                Code::StageLimitExceeded | Code::ResourceExhausted => OutcomeKind::Limit,
                _ => OutcomeKind::Refused,
            },
            Self::PackageItemStopped(record) => match record_stop_code(record) {
                Code::Cancelled => OutcomeKind::Cancelled,
                Code::StageLimitExceeded | Code::ResourceExhausted => OutcomeKind::Limit,
                _ => OutcomeKind::Refused,
            },
            Self::LoweringLimit { .. } => OutcomeKind::Limit,
            Self::Generation(error) => match generation_code(error) {
                Code::RuntimeInvariant => OutcomeKind::Fault,
                Code::ResourceExhausted | Code::StageLimitExceeded => OutcomeKind::Limit,
                Code::Cancelled => OutcomeKind::Cancelled,
                _ => OutcomeKind::Refused,
            },
            Self::ManifestEncoding(error) if manifest_encoding_exhausted(error) => {
                OutcomeKind::Limit
            }
            Self::ManifestEncoding(_) => OutcomeKind::Fault,
            Self::Registration(_) | Self::Compile(_) | Self::UnknownBackend { .. } => {
                OutcomeKind::Refused
            }
            Self::Fault(_) => OutcomeKind::Fault,
        }
    }

    /// The exact FR-272 cause of a retained ContractPackage read refusal.
    pub fn package_read_cause(&self) -> Option<&'static str> {
        if let Self::PackageRead(failure) = self {
            return failure.diagnostic().cause();
        }
        match self.envelope_refusal()? {
            EnvelopeRefusal::ContractPackageReadRefused { refusal } => {
                refusal.cause.map(package_read_refusal_cause)
            }
            _ => None,
        }
    }

    /// The complete CG refusal projection retained by the driver.
    pub fn package_read_refusal_projection(
        &self,
    ) -> Option<&filament_contract_codegen::ContractPackageRefusalProjection> {
        match self.envelope_refusal()? {
            EnvelopeRefusal::ContractPackageReadRefused { refusal } => Some(refusal),
            _ => None,
        }
    }

    /// The FR-272 diagnostic constructed at the CG reader boundary.
    pub fn package_read_diagnostic(&self) -> Option<&PackageReadDiagnostic> {
        match self {
            Self::PackageRead(failure) => Some(failure.diagnostic()),
            _ => None,
        }
    }

    /// The FR-272 fields derived from a retained, permitted reader limit.
    /// The original CG projection remains available unchanged in `PackageRead`.
    pub fn package_read_limit(&self) -> Option<PackageReadLimit> {
        if let Self::PackageRead(failure) = self {
            return failure.diagnostic().limit().cloned();
        }
        let EnvelopeRefusal::ContractPackageReadIncomplete { incomplete } =
            self.envelope_refusal()?
        else {
            return None;
        };
        let (cause, setting) = package_read_limit_mapping(incomplete.limit_kind)?;
        Some(PackageReadLimit {
            cause,
            setting,
            bound: incomplete.limit,
            actual: incomplete.consumed,
            path: if incomplete.limit_kind == CheckedPackageLimit::Bytes {
                None
            } else {
                incomplete.path.clone()
            },
        })
    }
}

fn outcome_kind_for_fsl(category: Category) -> OutcomeKind {
    match category {
        Category::Refusal | Category::Unsupported => OutcomeKind::Refused,
        Category::Incomplete => OutcomeKind::Cancelled,
        Category::InternalFailure => OutcomeKind::Fault,
        _ => OutcomeKind::Fault,
    }
}

fn package_read_refusal_code(code: CheckedPackageRefusalCode) -> &'static str {
    match code {
        CheckedPackageRefusalCode::UnknownContractVersion => "unknown_contract_version",
        CheckedPackageRefusalCode::MalformedWire => "malformed_wire",
        CheckedPackageRefusalCode::DuplicateMember => "duplicate_member",
        CheckedPackageRefusalCode::UnknownMember => "unknown_member",
        CheckedPackageRefusalCode::NoncanonicalWire => "noncanonical_wire",
        CheckedPackageRefusalCode::UnknownRequiredCapability => "unknown_required_capability",
        CheckedPackageRefusalCode::InvalidSemanticGraph => "invalid_semantic_graph",
        CheckedPackageRefusalCode::InvalidSourceMap => "invalid_source_map",
        CheckedPackageRefusalCode::UnsupportedNodeTag => "unsupported_node_tag",
        CheckedPackageRefusalCode::UnsupportedConstruct => "unsupported_construct",
        CheckedPackageRefusalCode::MissingDeclaration => "missing_declaration",
        CheckedPackageRefusalCode::InvalidModelBinding => "invalid_model_binding",
        CheckedPackageRefusalCode::InvalidTimedModel => "invalid_timed_model",
        CheckedPackageRefusalCode::InvalidPackage => "invalid_package",
        CheckedPackageRefusalCode::IllTyped => "ill_typed",
        CheckedPackageRefusalCode::AmbiguousDeclaration => "ambiguous_declaration",
        CheckedPackageRefusalCode::MissingImport => "missing_import",
        CheckedPackageRefusalCode::UnknownProfile => "unknown_profile",
        CheckedPackageRefusalCode::WrongSnapshot => "wrong_snapshot",
    }
}

#[implements("FR-001-AC-22")]
fn package_read_refusal_cause(cause: CheckedPackageRefusalCause) -> &'static str {
    match cause {
        CheckedPackageRefusalCause::NonBooleanRoot => "non-boolean-root",
        CheckedPackageRefusalCause::MissingTimedModel => "missing-timed-model",
        CheckedPackageRefusalCause::TimedNodeReference => "timed-node-reference",
        CheckedPackageRefusalCause::DuplicateClockPlace => "duplicate-clock-place",
        CheckedPackageRefusalCause::MalformedClockPlace => "malformed-clock-place",
        CheckedPackageRefusalCause::InvalidTimeQuantity => "invalid-time-quantity",
        CheckedPackageRefusalCause::ClockWithoutDenseTime => "clock-without-dense-time",
        CheckedPackageRefusalCause::MalformedJson => "malformed-json",
        CheckedPackageRefusalCause::MissingMember => "missing-member",
        CheckedPackageRefusalCause::UnknownMember => "unknown-member",
        CheckedPackageRefusalCause::WrongValueKind => "wrong-value-kind",
        CheckedPackageRefusalCause::DefinitionCycle => "definition-cycle",
        CheckedPackageRefusalCause::IncompatibleDefinition => "incompatible-definition",
        CheckedPackageRefusalCause::FeatureSetMismatch => "feature-set-mismatch",
        CheckedPackageRefusalCause::InsufficientNextCharge => "insufficient-next-charge",
        CheckedPackageRefusalCause::MissingName => "missing-name",
        CheckedPackageRefusalCause::WrongObservation => "wrong-observation",
        CheckedPackageRefusalCause::DeclarationForm => "declaration-form",
        CheckedPackageRefusalCause::WrongExport => "wrong-export",
        CheckedPackageRefusalCause::InvalidDerivedShape => "invalid-derived-shape",
        CheckedPackageRefusalCause::MalformedDeclaration => "malformed-declaration",
        CheckedPackageRefusalCause::UnknownOperation => "unknown-operation",
        CheckedPackageRefusalCause::OperationClassMismatch => "operation-class-mismatch",
        CheckedPackageRefusalCause::OperationLawMissing => "operation-law-missing",
        CheckedPackageRefusalCause::OperationLawMismatch => "operation-law-mismatch",
        CheckedPackageRefusalCause::OperationLawUnselected => "operation-law-unselected",
        CheckedPackageRefusalCause::OperationModeMismatch => "operation-mode-mismatch",
        CheckedPackageRefusalCause::OperationModeTypeMismatch => "operation-mode-type-mismatch",
        CheckedPackageRefusalCause::OperationMemberMismatch => "operation-member-mismatch",
        CheckedPackageRefusalCause::OperatorIneligible => "operator-ineligible",
        CheckedPackageRefusalCause::ExpressionForm => "expression-form",
        CheckedPackageRefusalCause::DeclarationNominalMismatch => "declaration-nominal-mismatch",
        CheckedPackageRefusalCause::AmbiguousName => "ambiguous-name",
        CheckedPackageRefusalCause::MissingSelection => "missing-selection",
        CheckedPackageRefusalCause::WrongModelSelection => "wrong-model-selection",
        CheckedPackageRefusalCause::ConflictingBinding => "conflicting-binding",
        CheckedPackageRefusalCause::UnpreservedModelMeaning => "unpreserved-model-meaning",
        CheckedPackageRefusalCause::ConflictingDefinition => "conflicting-definition",
        CheckedPackageRefusalCause::InvalidValue => "invalid-value",
        CheckedPackageRefusalCause::DuplicateMember => "duplicate-member",
        CheckedPackageRefusalCause::TypeMismatch => "type-mismatch",
        CheckedPackageRefusalCause::UnitMismatch => "unit-mismatch",
        CheckedPackageRefusalCause::UnsupportedSelection => "unsupported-selection",
        CheckedPackageRefusalCause::WrongSelectionRole => "wrong-selection-role",
        CheckedPackageRefusalCause::InexactInteger => "inexact-integer",
        CheckedPackageRefusalCause::InexactNumber => "inexact-number",
        CheckedPackageRefusalCause::InvalidSemanticGraph => "invalid-semantic-graph",
        CheckedPackageRefusalCause::InvalidTaskSet => "invalid-task-set",
        CheckedPackageRefusalCause::StaleNodeKey => "stale-node-key",
        CheckedPackageRefusalCause::ClockReadOutsideConstraint => "clock-read-outside-constraint",
    }
}

fn package_read_limit_mapping(limit: CheckedPackageLimit) -> Option<(&'static str, &'static str)> {
    match limit {
        CheckedPackageLimit::Bytes => {
            Some(("input-bytes-exceeded", "CheckedPackageReadLimits.bytes"))
        }
        CheckedPackageLimit::Nodes => {
            Some(("node-count-exceeded", "CheckedPackageReadLimits.nodes"))
        }
        CheckedPackageLimit::Edges => {
            Some(("edge-count-exceeded", "CheckedPackageReadLimits.edges"))
        }
        CheckedPackageLimit::Occurrences => Some((
            "occurrence-count-exceeded",
            "CheckedPackageReadLimits.occurrences",
        )),
        CheckedPackageLimit::Diagnostics => None,
    }
}

fn manifest_encoding_exhausted(error: &filament_canonical::Error) -> bool {
    matches!(
        error,
        filament_canonical::Error::Limit(_) | filament_canonical::Error::Allocation { .. }
    )
}

/// A generator selecting an excluded driver position breaks the driver's
/// join; the other package-request errors retain CG's request classification.
fn package_request_code(error: &PackageRequestError) -> Code {
    match error {
        PackageRequestError::Stopped(stop) => bounded_stop_code(stop),
        PackageRequestError::ExcludedDriverIndex { .. } => Code::RuntimeInvariant,
        PackageRequestError::SourceMismatch { .. }
        | PackageRequestError::ItemPositions { .. }
        | PackageRequestError::Count { .. }
        | PackageRequestError::Identity { .. }
        | PackageRequestError::AccountingIdentity { .. }
        | PackageRequestError::Position { .. }
        | PackageRequestError::OrphanContextRoot { .. }
        | PackageRequestError::ReachedClosure { .. } => Code::InvalidRequest,
    }
}

fn record_stop_code(record: &StopRecord) -> Code {
    fsl_replay_base::shared_wire::diagnostic::stop_catalog(record).0
}

/// The caller cancellation a stop record names, if it records one.
fn record_cancel_cause(record: &StopRecord) -> Option<CancelCause> {
    match record.cause {
        StopCause::Cancelled => Some(CancelCause::Requested),
        StopCause::Deadline => Some(CancelCause::Deadline),
        _ => None,
    }
}

fn bounded_stop_code(stop: &Stop) -> Code {
    match stop {
        Stop::Cancelled { .. } => Code::Cancelled,
        Stop::ValueLimit { .. } => Code::StageLimitExceeded,
        Stop::Physical(_) => Code::ResourceExhausted,
        Stop::Semantic(_) => Code::InvalidRequest,
    }
}

/// The catalog code of a generation refusal. The driver routes each item
/// with the kind CG's own conversion gave it, once per request index, so a
/// kind disagreement, a duplicate index, a duplicate harness, a Kani record-count
/// mismatch, a Kani duplicate position out of range and an empty Kani request are
/// internal faults. A missing kind context or a malformed Kani context is
/// the caller's request; the Kani item ceiling and an oversized oracle source
/// are limits; a claim-map or location-map serialization failure and an
/// unknown Contract Runtime variant are internal faults (IR-294's Kani arm
/// derives the claim map itself; nothing the driver supplies can cause
/// them).
fn generation_code(error: &RoutedGenerationError) -> Code {
    match error {
        RoutedGenerationError::Stopped(stop)
        | RoutedGenerationError::Package(PackageRequestError::Stopped(stop)) => {
            bounded_stop_code(stop)
        }
        RoutedGenerationError::ScalarSelectionMismatch { .. } => Code::InvalidRequest,
        RoutedGenerationError::Package(error) => package_request_code(error),
        RoutedGenerationError::BackendKindDisagrees { .. }
        | RoutedGenerationError::ExcludedDriverIndex { .. }
        | RoutedGenerationError::DuplicateRequestIndex { .. }
        | RoutedGenerationError::DuplicateHarness { .. }
        | RoutedGenerationError::KaniRecordCountMismatch { .. }
        | RoutedGenerationError::KaniDuplicatePositionOutOfRange { .. }
        | RoutedGenerationError::Kani(
            KaniObligationError::EmptyRequest | KaniObligationError::TractabilityTable(_),
        ) => Code::RuntimeInvariant,
        RoutedGenerationError::Kani(KaniObligationError::TooManyItems { .. }) => {
            Code::ResourceExhausted
        }
        RoutedGenerationError::Kani(KaniObligationError::Stopped(stop)) => bounded_stop_code(stop),
        RoutedGenerationError::Kani(KaniObligationError::CheckedSelectionAllocation { .. }) => {
            Code::ResourceExhausted
        }
        RoutedGenerationError::Kani(KaniObligationError::CheckedGraphRefused) => {
            Code::InvalidPackage
        }
        RoutedGenerationError::ContractScalar(inner) => match inner.as_ref() {
            ContractScalarError::Request(error) => package_request_code(error),
            ContractScalarError::Oracle(oracle) => oracle_code(oracle),
        },
        RoutedGenerationError::UnauthenticatedOperationView { .. } => Code::RuntimeInvariant,
        // FR-020: CG found the driver's projected requirement or keyed record
        // disagreeing with the authenticated selection. The driver built both
        // from FSL's own record, so it is a broken join, not the caller's input.
        RoutedGenerationError::RequirementRecord { .. } => Code::RuntimeInvariant,
        RoutedGenerationError::MissingKindContext { .. }
        | RoutedGenerationError::Kani(KaniObligationError::InvalidUnwind { .. }) => {
            Code::InvalidRequest
        }
    }
}

/// The catalog code of a whole-generation FR-014 oracle failure.
fn oracle_code(error: &OracleGenerationError) -> Code {
    match error {
        OracleGenerationError::ContextPackageMismatch { .. }
        | OracleGenerationError::ContextPackageContentMismatch
        | OracleGenerationError::MissingOriginalCheckedPackage
        | OracleGenerationError::ContractSourceMismatch => Code::InvalidRequest,
        OracleGenerationError::CheckedPackageEncoding
        | OracleGenerationError::UnauthenticatedRequestedRootKind { .. } => Code::RuntimeInvariant,
        OracleGenerationError::EnumReconstruction(_) => Code::InvalidPackage,
        OracleGenerationError::EnvironmentAdmission(failure) => match failure {
            filament_semantic_value::declaration::EnvironmentFailure::Refused(_) => {
                Code::InvalidPackage
            }
            filament_semantic_value::declaration::EnvironmentFailure::Limit(_) => {
                Code::ResourceExhausted
            }
        },
        OracleGenerationError::SourceTooLarge { .. }
        | OracleGenerationError::ArtifactTooLarge { .. }
        | OracleGenerationError::ArtifactCountExceeded { .. }
        | OracleGenerationError::BundleTooLarge { .. } => Code::ResourceExhausted,
        OracleGenerationError::PackageRequest(error) => package_request_code(error),
        OracleGenerationError::ContractPackageUnavailable
        | OracleGenerationError::InvalidTypeSearchBound => Code::InvalidRequest,
        OracleGenerationError::Stopped(stop) | OracleGenerationError::KaniReaderStopped(stop) => {
            bounded_stop_code(stop)
        }
        OracleGenerationError::ReaderBoundsExceeded => Code::StageLimitExceeded,
        OracleGenerationError::ClaimMapSerialization
        | OracleGenerationError::LocationMapSerialization
        | OracleGenerationError::InvalidPlanState
        | OracleGenerationError::UnknownRuntimeVariant { .. } => Code::RuntimeInvariant,
        // The Kani-harness entry re-reads the package bytes the driver retained
        // after IR admitted them, so a refusal or an unreadable catalog breaks
        // that join; a reader that hits the caller's limit is a limit.
        OracleGenerationError::KaniReaderRefused(_)
        | OracleGenerationError::KaniReaderCatalogUnavailable(_) => Code::RuntimeInvariant,
        OracleGenerationError::KaniReaderIncomplete(incomplete) => {
            if incomplete.limit_kind == CheckedPackageLimit::Diagnostics {
                Code::RuntimeInvariant
            } else {
                Code::StageLimitExceeded
            }
        }
        // CG retained an input-admission failure as a typed generation error;
        // preserve its caller-facing package classification here. Serialization
        // and emitted-input decoding are generator invariants.
        OracleGenerationError::KaniInputRefused(_) => Code::InvalidPackage,
        OracleGenerationError::KaniInputSerialization
        | OracleGenerationError::KaniInputDecoding => Code::RuntimeInvariant,
        OracleGenerationError::KaniOwnerPathRefused { code } => owner_path_code(*code),
        OracleGenerationError::KaniUnsupportedBody { .. }
        | OracleGenerationError::KaniNestedCallBody { .. } => Code::InvalidRequest,
    }
}

/// The catalog code of a Kani-harness owner-path failure: the driver-built
/// join breaking is an internal fault; FSL not issuing what the requested
/// function needs is the request's.
fn owner_path_code(code: CheckedFunctionErrorCode) -> Code {
    match code {
        CheckedFunctionErrorCode::InvalidIdentity
        | CheckedFunctionErrorCode::PackageEncoding
        | CheckedFunctionErrorCode::OwnerIdentityMismatch
        | CheckedFunctionErrorCode::SelectionRefused
        | CheckedFunctionErrorCode::MissingCallOccurrence
        | CheckedFunctionErrorCode::AmbiguousCallOccurrence
        | CheckedFunctionErrorCode::ApplicationBeginRefused => Code::RuntimeInvariant,
        CheckedFunctionErrorCode::Acquisition
        | CheckedFunctionErrorCode::NominalDeclaration
        | CheckedFunctionErrorCode::OwnerPackage
        | CheckedFunctionErrorCode::FacadeLookup
        | CheckedFunctionErrorCode::ModelIntake
        | CheckedFunctionErrorCode::NestedCallSiteRefused
        | CheckedFunctionErrorCode::RegistrationNotAccepted => Code::InvalidRequest,
        CheckedFunctionErrorCode::Stopped => Code::ResourceExhausted,
    }
}

/// `CompileRefusal`'s own `code()` is the bare catalog `Code`; its doc
/// promises `code/cause` (e.g. `missing_import/missing-selection`) wherever
/// the refusing stage names one. `code()` carries no cause on its own, so
/// this renders `code/cause` when [`compile_cause`] finds one, or the bare
/// code otherwise.
fn compile_code(refusal: &CompileRefusal) -> String {
    let code = refusal.code().as_str();
    match compile_cause(refusal) {
        Some(cause) => format!("{code}/{cause}"),
        None => code.to_owned(),
    }
}

/// The catalog cause a `CompileRefusal` names, where its refusing stage
/// records one: `Check`'s first refusal, `Profile`'s first refusal (FR-110),
/// `Limit`'s limit kind, `Link`, an ADR-015 D-1 `Import` or `DependencyInput`
/// refusal, or (through a `Dependency` wrapper) the library refusal it carries.
/// Exhaustive, not a catch-all: `Source`,
/// `Forms`, `Intake` (a `model` declaration's own domain-package intake,
/// not an ADR-015 D-1 import), `Assembly`, `Emit` and `Omitted` name no
/// cause in FSL's own catalog today.
fn compile_cause(refusal: &CompileRefusal) -> Option<&'static str> {
    match refusal {
        CompileRefusal::Source(_)
        | CompileRefusal::SourceDiagnostics { .. }
        | CompileRefusal::CheckerRefusalCustody { .. }
        | CompileRefusal::Forms { .. }
        | CompileRefusal::Intake { .. }
        | CompileRefusal::OperationClause { .. }
        | CompileRefusal::TypeInvariant { .. }
        | CompileRefusal::Assembly { .. }
        | CompileRefusal::Emit(..)
        | CompileRefusal::Omitted(_)
        | CompileRefusal::CanonicalIdentity(_) => None,
        CompileRefusal::UnitList(refusal) => refusal.cause(),
        CompileRefusal::Limit(limit) => Some(limit.kind().catalog_cause()),
        CompileRefusal::Profile { refusals, .. } => Some(refusals.first().cause()),
        CompileRefusal::Check { refusals } => {
            refusals.first().and_then(|refusal| refusal.cause.cause())
        }
        CompileRefusal::DependencyInput(refusal) => refusal.cause(),
        CompileRefusal::Import { refusal, .. } => refusal.cause(),
        CompileRefusal::Dependency { refusal, .. } => compile_cause(refusal),
        CompileRefusal::Link(refusal) => refusal.cause(),
        CompileRefusal::Extension(refusal) => Some(refusal.cause().as_str()),
    }
}

fn join(backends: &[BackendId]) -> String {
    backends
        .iter()
        .map(BackendId::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn generation_message(error: &RoutedGenerationError) -> String {
    match error {
        RoutedGenerationError::Stopped(stop)
        | RoutedGenerationError::Package(PackageRequestError::Stopped(stop)) => {
            format!("Codegen generation stopped at a caller bound or cancellation: {stop:?}")
        }
        RoutedGenerationError::ExcludedDriverIndex {
            request_index,
            node_id,
        } => format!("request item {request_index} targets excluded driver position {node_id:?}"),
        RoutedGenerationError::ScalarSelectionMismatch { request_index } => {
            format!("request item {request_index} did not match its admitted scalar selection")
        }
        RoutedGenerationError::Package(error) => {
            format!("the admitted package request was inconsistent: {error:?}")
        }
        RoutedGenerationError::ContractScalar(inner) => match inner.as_ref() {
            ContractScalarError::Request(error) => {
                format!("the scalar package request was inconsistent: {error:?}")
            }
            ContractScalarError::Oracle(error) => {
                format!(
                    "the derived claim map failed to generate: {}",
                    oracle_message(error)
                )
            }
        },
        RoutedGenerationError::UnauthenticatedOperationView {
            request_index,
            node_id,
        } => format!(
            "request item {request_index} targets operation {node_id:?} without an authenticated operation view"
        ),
        RoutedGenerationError::BackendKindDisagrees {
            request_index,
            backend,
            routed,
            converted,
        } => format!(
            "request item {request_index} was routed to `{}` as {}, which converts to {}",
            backend.id().as_str(),
            routed.identity(),
            converted.as_ref().map_or("no kind", |kind| kind.identity())
        ),
        RoutedGenerationError::DuplicateRequestIndex { request_index } => {
            format!("request index {request_index} is routed twice")
        }
        RoutedGenerationError::DuplicateHarness { harness } => {
            format!("Kani harness `{harness}` is emitted more than once")
        }
        RoutedGenerationError::KaniRecordCountMismatch { records, items } => {
            format!("Kani returned {records} record(s) for {items} item(s)")
        }
        RoutedGenerationError::KaniDuplicatePositionOutOfRange { first_index, items } => {
            format!("Kani duplicate position {first_index} is outside {items} item(s)")
        }
        RoutedGenerationError::MissingKindContext { kind } => {
            format!("no generation context for backend kind {}", kind.identity())
        }
        RoutedGenerationError::RequirementRecord {
            request_index,
            occurrence,
            mismatch,
        } => format!(
            "request item {request_index} at {occurrence:?} disagrees with its requirement record: {mismatch:?}"
        ),
        RoutedGenerationError::Kani(error) => {
            format!("the Kani arm refused: {}", kani_message(error))
        }
    }
}

fn oracle_message(error: &OracleGenerationError) -> String {
    match error {
        OracleGenerationError::ContextPackageMismatch { .. } => {
            format!("the selected command context does not belong to its package: {error:?}")
        }
        OracleGenerationError::ContextPackageContentMismatch => {
            "the selected command context differs from the original checked package".to_owned()
        }
        OracleGenerationError::MissingOriginalCheckedPackage => {
            "a command context was supplied without the original checked package".to_owned()
        }
        OracleGenerationError::ContractSourceMismatch => {
            "the lowered contract package names a different original checked package".to_owned()
        }
        OracleGenerationError::CheckedPackageEncoding => {
            "the original checked package could not be re-encoded for comparison".to_owned()
        }
        OracleGenerationError::UnauthenticatedRequestedRootKind { request_index, .. } => {
            format!("request item {request_index} has a root kind a plain read cannot authenticate")
        }
        OracleGenerationError::EnumReconstruction(_) => {
            format!("the admitted enum graph could not be reconstructed: {error:?}")
        }
        OracleGenerationError::EnvironmentAdmission(_) => {
            format!("semantic environment admission stopped: {error:?}")
        }
        OracleGenerationError::PackageRequest(error) => {
            format!("the admitted package request was inconsistent: {error:?}")
        }
        OracleGenerationError::Stopped(stop) => {
            format!("Contract IR generation stopped: {stop:?}")
        }
        OracleGenerationError::InvalidTypeSearchBound => {
            "the type-search bound cannot represent its first required count".to_owned()
        }
        OracleGenerationError::ReaderBoundsExceeded => {
            "a generated package read exceeded its caller bounds".to_owned()
        }
        OracleGenerationError::ContractPackageUnavailable => {
            "the lowered record has no admitted Contract IR package".to_owned()
        }
        OracleGenerationError::SourceTooLarge {
            bytes,
            limit,
            setting,
        } => {
            format!("the generated source is {bytes} byte(s), over {setting} limit {limit}")
        }
        OracleGenerationError::ArtifactTooLarge { bytes, limit } => {
            format!("generated artifact size {bytes} exceeds publication limit {limit}")
        }
        OracleGenerationError::ArtifactCountExceeded { count, limit } => {
            format!("generated artifact count {count} exceeds publication limit {limit}")
        }
        OracleGenerationError::BundleTooLarge { bytes, limit } => {
            format!("generated bundle size {bytes} exceeds publication limit {limit}")
        }
        OracleGenerationError::ClaimMapSerialization => {
            "the claim map could not be serialized".to_owned()
        }
        OracleGenerationError::LocationMapSerialization => {
            "the location map could not be serialized".to_owned()
        }
        OracleGenerationError::UnknownRuntimeVariant { enum_name } => {
            format!("Contract Runtime's `{enum_name}` yielded an unknown variant")
        }
        OracleGenerationError::InvalidPlanState => {
            "the validated oracle plan violated a rendering invariant".to_owned()
        }
        OracleGenerationError::KaniReaderRefused(refusal) => {
            format!("the Kani harness reader refused the retained package: {refusal:?}")
        }
        OracleGenerationError::KaniReaderStopped(stop) => {
            format!("the Kani harness reader stopped: {stop:?}")
        }
        OracleGenerationError::KaniReaderIncomplete(incomplete) => {
            format!("the Kani harness reader stopped at a limit: {incomplete:?}")
        }
        OracleGenerationError::KaniInputRefused(refusal) => {
            format!("the Kani harness inputs were refused: {refusal:?}")
        }
        OracleGenerationError::KaniInputSerialization => {
            "the Kani harness inputs could not be serialized".to_owned()
        }
        OracleGenerationError::KaniInputDecoding => {
            "the emitted Kani harness inputs could not be decoded".to_owned()
        }
        OracleGenerationError::KaniReaderCatalogUnavailable(error) => {
            format!("the Kani harness reader could not read its operation catalog: {error:?}")
        }
        OracleGenerationError::KaniOwnerPathRefused { code } => {
            format!("the Kani harness owner path refused ({code:?})")
        }
        OracleGenerationError::KaniUnsupportedBody { reason } => match reason {
            KaniUnsupportedReason::BodyShape => {
                "the requested function body is not a supported integer scalar operator".to_owned()
            }
            KaniUnsupportedReason::CompositeEqualityProofUnavailable => {
                "composite equality has no fieldwise equality proof against Exact".to_owned()
            }
            KaniUnsupportedReason::QualifiedName => {
                "the requested function name is not a single segment".to_owned()
            }
            KaniUnsupportedReason::SourceIndex => {
                "the requested function has no body index in source order".to_owned()
            }
        },
        OracleGenerationError::KaniNestedCallBody { function } => {
            format!("the requested function {function:?} has a nested-call body")
        }
    }
}

fn kani_message(error: &KaniObligationError) -> String {
    match error {
        KaniObligationError::Stopped(stop) => {
            format!("Kani generation stopped at a caller bound or cancellation: {stop:?}")
        }
        KaniObligationError::CheckedSelectionAllocation { requested } => {
            format!("Kani checked-rule selection could not allocate {requested} bytes")
        }
        KaniObligationError::CheckedGraphRefused => {
            "Kani could not read the admitted checked scalar graph".to_owned()
        }
        KaniObligationError::EmptyRequest => "the request names no items".to_owned(),
        KaniObligationError::TooManyItems { count } => format!("{count} items exceed the ceiling"),
        KaniObligationError::InvalidUnwind { unwind } => {
            format!("unwind bound {unwind} is out of range")
        }
        KaniObligationError::TractabilityTable(error) => {
            format!("internal fault: CG tractability table failed to load: {error:?}")
        }
    }
}

#[implements("FR-001-AC-22")]
fn envelope_message(refusal: &EnvelopeRefusal) -> String {
    match refusal {
        EnvelopeRefusal::ScalarGraphRefused => {
            "CG could not read the admitted scalar graph".to_owned()
        }
        EnvelopeRefusal::ScalarPreflightStopped { stop } => {
            format!("CG scalar preflight stopped: {stop:?}")
        }
        EnvelopeRefusal::ValueClausePreflightStopped { stop } => {
            format!("CG value-clause preflight stopped: {stop:?}")
        }
        EnvelopeRefusal::ContractPackageReadStopped { stop } => {
            format!("CG ContractPackage read stopped: {stop:?}")
        }
        EnvelopeRefusal::ContractPackageCatalogUnavailable { path, message } => {
            format!("CG owner catalog unavailable at `{path}`: {message}")
        }
        EnvelopeRefusal::InvalidCapability {
            cause,
            member,
            received,
        } => format!(
            "CG refused the negotiation envelope: invalid_capability/{cause}: `{member}` is `{received}`"
        ),
        EnvelopeRefusal::ManifestRepeatsBackendIdentity { identity } => {
            format!("internal fault: CG negotiation manifest repeats backend identity `{identity}`")
        }
        EnvelopeRefusal::ContractPackageReadRefused { refusal } => format!(
            "CG ContractPackage reader refused with {}: {refusal:?}",
            package_read_refusal_code(refusal.code)
        ),
        EnvelopeRefusal::ContractPackageReadIncomplete { incomplete } => format!(
            "CG ContractPackage reader reached its {:?} limit: {incomplete:?}",
            incomplete.limit_kind
        ),
    }
}

#[cfg(test)]
#[path = "refusal/tests.rs"]
mod tests;
