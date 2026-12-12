// SPDX-License-Identifier: AGPL-3.0-or-later

use fsl_command::command::{GenerateExecution, GenerateSettlement};
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;

pub(super) enum GenerateInvariant {
    SelectedRequestIndexLost,
    CheckedPackageLostAdmittedInputs,
    NegotiationSettlementCountMismatch,
    EnvelopeOmittedRequestItem,
    StrictPackageRefusalBeforeNegotiation,
    DispositionMissingTypedDiagnostic,
    CheckedPackageRouteMissingSourceLowering,
    SelectedItemMissingPackedRequestPosition,
    SelectedGenerateItemMissingLoweredRequirement,
    SelectedBackendAbsentManifest,
    ProofTargetMissingKaniContext,
    SelectedRequirementNodeAbsentStrictPackage,
    AdmittedBackendRouteRejectedByCodegen,
    SelectedValueValidityMissingProjection,
    AdmittedKaniMemoryCeilingZero,
    SingletonGenerationRejectedAfterPreflight,
    SingletonOutputOmitted,
    ObligationRecordEncodingFailed,
    PackageRefusalAfterSelectedBackend,
    ParsedProgramNotRetained,
    ProfileCheckFailureCouldNotBeWritten,
    RegisteredBackendMissingManifest,
    RegisteredBackendMissingToolRecord,
    RegisteredToolRecordInvalidJson,
    RegisteredToolRecordInvalid,
    FslRefusalMissingDiagnostics,
    FslStageFault(String),
}

impl GenerateInvariant {
    const CAUSE: &'static str = "established-invariant-broken";
    const CODE: &'static str = "runtime_invariant";

    fn message(&self) -> &str {
        match self {
            Self::SelectedRequestIndexLost => {
                "a selected request index lost its item before lowering"
            }
            Self::CheckedPackageLostAdmittedInputs => {
                "the checked-package route lost its admitted inputs"
            }
            Self::NegotiationSettlementCountMismatch => {
                "CG negotiation returned a settlement count different from the admitted items"
            }
            Self::EnvelopeOmittedRequestItem => "CG envelope omitted a request item",
            Self::StrictPackageRefusalBeforeNegotiation => {
                "CG refused the strict checked package item before FR-290 negotiation"
            }
            Self::DispositionMissingTypedDiagnostic => "CG disposition lacked its typed diagnostic",
            Self::CheckedPackageRouteMissingSourceLowering => {
                "checked-package route has no source lowering"
            }
            Self::SelectedItemMissingPackedRequestPosition => {
                "selected item has no packed request position"
            }
            Self::SelectedGenerateItemMissingLoweredRequirement => {
                "selected generate item has no lowered requirement"
            }
            Self::SelectedBackendAbsentManifest => {
                "selected backend is absent from the admitted manifest"
            }
            Self::ProofTargetMissingKaniContext => {
                "FSL admitted a proof target without its Kani context"
            }
            Self::SelectedRequirementNodeAbsentStrictPackage => {
                "selected requirement node is absent from strict package"
            }
            Self::AdmittedBackendRouteRejectedByCodegen => "CG refused the admitted routed backend",
            Self::SelectedValueValidityMissingProjection => {
                "selected value-validity item lacks its strict FR-020 projection"
            }
            Self::AdmittedKaniMemoryCeilingZero => "the admitted Kani memory ceiling is zero",
            Self::SingletonGenerationRejectedAfterPreflight => {
                "CG rejected singleton generation after preflight"
            }
            Self::SingletonOutputOmitted => "CG omitted the selected singleton output",
            Self::ObligationRecordEncodingFailed => "CG obligation record could not be encoded",
            Self::PackageRefusalAfterSelectedBackend => {
                "CG returned a package refusal after selecting an admitted generation backend"
            }
            Self::ParsedProgramNotRetained => {
                "FSL source admission did not retain the parsed program"
            }
            Self::ProfileCheckFailureCouldNotBeWritten => {
                "FSL profile check failure could not be written"
            }
            Self::RegisteredBackendMissingManifest => {
                "registered generation backend has no retained manifest"
            }
            Self::RegisteredBackendMissingToolRecord => {
                "registered generation backend has no retained FR-331 tool record"
            }
            Self::RegisteredToolRecordInvalidJson => {
                "registered generation backend tool record is not valid retained JSON"
            }
            Self::RegisteredToolRecordInvalid => {
                "registered generation backend has an invalid FR-331 tool record"
            }
            Self::FslRefusalMissingDiagnostics => "FSL refusal had no diagnostics",
            Self::FslStageFault(message) => message,
        }
    }
}

pub(super) fn internal_generate_settlement(failure: GenerateInvariant) -> GenerateSettlement {
    GenerateSettlement::internal_failure(OutcomeDiagnostic::new(
        Some(GenerateInvariant::CAUSE),
        GenerateInvariant::CODE,
        None,
        failure.message(),
    ))
}

pub(super) fn internal_generate_execution(failure: GenerateInvariant) -> GenerateExecution {
    GenerateExecution {
        settlement: internal_generate_settlement(failure),
        artifacts: Vec::new(),
    }
}
