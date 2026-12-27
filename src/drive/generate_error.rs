// SPDX-License-Identifier: AGPL-3.0-or-later

use std::borrow::Cow;

use fsl_command::command::{GenerateExecution, GenerateSettlement};
use fsl_replay_base::outcome::diagnostic::OutcomeDiagnostic;
use ix_trace_rs::implements;

pub(super) enum GenerateInvariant {
    SelectedRequestIndexLost,
    CheckedPackageLostAdmittedInputs,
    NegotiationSettlementCountMismatch,
    EnvelopeOmittedRequestItem,
    /// CG settled the item with no backend, and its contract model's record
    /// is not one an admitted item can have: `lowered`, an absent key, or a
    /// defensive body refusal or stop. An unsupported or unbounded claim
    /// settles `unsupported` and a reached lowering limit `incomplete`
    /// instead.
    StrictPackageRefusalBeforeNegotiation {
        claim: String,
        target: String,
    },
    DispositionMissingTypedDiagnostic,
    CheckedPackageRouteMissingSourceLowering,
    SelectedItemMissingPackedRequestPosition,
    SelectedGenerateItemMissingLoweredRequirement,
    SelectedClaimOccurrenceMismatch,
    SelectedBackendRouteMismatch,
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

    #[implements("FR-002-AC-37")]
    fn message(&self) -> Cow<'_, str> {
        let text: &str = match self {
            Self::StrictPackageRefusalBeforeNegotiation { claim, target } => {
                return Cow::Owned(format!(
                    "the code generator could not lower claim `{claim}` for target `{target}` into its contract model, so no backend was chosen"
                ));
            }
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
            Self::SelectedClaimOccurrenceMismatch => {
                "generation does not match the checked occurrence routed for this request item"
            }
            Self::SelectedBackendRouteMismatch => {
                "generation does not match the backend routed for this request item"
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
                "selected value-validity item lacks its requirement projection"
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
                "registered generation backend has no retained tool record"
            }
            Self::RegisteredToolRecordInvalidJson => {
                "registered generation backend tool record is not valid retained JSON"
            }
            Self::RegisteredToolRecordInvalid => {
                "registered generation backend has an invalid tool record"
            }
            Self::FslRefusalMissingDiagnostics => "FSL refusal had no diagnostics",
            Self::FslStageFault(message) => message,
        };
        Cow::Borrowed(text)
    }
}

pub(super) fn internal_generate_settlement(failure: GenerateInvariant) -> GenerateSettlement {
    GenerateSettlement::internal_failure(OutcomeDiagnostic::new(
        Some(GenerateInvariant::CAUSE),
        GenerateInvariant::CODE,
        None,
        failure.message().into_owned(),
    ))
}

pub(super) fn internal_generate_execution(failure: GenerateInvariant) -> GenerateExecution {
    GenerateExecution {
        settlement: internal_generate_settlement(failure),
        artifacts: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::GenerateInvariant;

    /// Every invariant message the generate route can write names what broke,
    /// never a requirement id.
    #[trace("FR-002-AC-37")]
    #[test]
    fn invariant_messages_name_no_requirement_id() {
        use GenerateInvariant as I;
        let all = [
            I::SelectedRequestIndexLost,
            I::CheckedPackageLostAdmittedInputs,
            I::NegotiationSettlementCountMismatch,
            I::EnvelopeOmittedRequestItem,
            I::StrictPackageRefusalBeforeNegotiation {
                claim: "AtMostFour".to_owned(),
                target: "runtime-monitor".to_owned(),
            },
            I::DispositionMissingTypedDiagnostic,
            I::CheckedPackageRouteMissingSourceLowering,
            I::SelectedItemMissingPackedRequestPosition,
            I::SelectedGenerateItemMissingLoweredRequirement,
            I::SelectedClaimOccurrenceMismatch,
            I::SelectedBackendRouteMismatch,
            I::SelectedBackendAbsentManifest,
            I::ProofTargetMissingKaniContext,
            I::SelectedRequirementNodeAbsentStrictPackage,
            I::AdmittedBackendRouteRejectedByCodegen,
            I::SelectedValueValidityMissingProjection,
            I::AdmittedKaniMemoryCeilingZero,
            I::SingletonGenerationRejectedAfterPreflight,
            I::SingletonOutputOmitted,
            I::ObligationRecordEncodingFailed,
            I::PackageRefusalAfterSelectedBackend,
            I::ParsedProgramNotRetained,
            I::ProfileCheckFailureCouldNotBeWritten,
            I::RegisteredBackendMissingManifest,
            I::RegisteredBackendMissingToolRecord,
            I::RegisteredToolRecordInvalidJson,
            I::RegisteredToolRecordInvalid,
            I::FslRefusalMissingDiagnostics,
            I::FslStageFault("stage S3 faulted".to_owned()),
        ];
        // The match fails to compile when a variant is added, so the list
        // above has to grow with it.
        for invariant in &all {
            match invariant {
                I::SelectedRequestIndexLost
                | I::CheckedPackageLostAdmittedInputs
                | I::NegotiationSettlementCountMismatch
                | I::EnvelopeOmittedRequestItem
                | I::StrictPackageRefusalBeforeNegotiation { .. }
                | I::DispositionMissingTypedDiagnostic
                | I::CheckedPackageRouteMissingSourceLowering
                | I::SelectedItemMissingPackedRequestPosition
                | I::SelectedGenerateItemMissingLoweredRequirement
                | I::SelectedClaimOccurrenceMismatch
                | I::SelectedBackendRouteMismatch
                | I::SelectedBackendAbsentManifest
                | I::ProofTargetMissingKaniContext
                | I::SelectedRequirementNodeAbsentStrictPackage
                | I::AdmittedBackendRouteRejectedByCodegen
                | I::SelectedValueValidityMissingProjection
                | I::AdmittedKaniMemoryCeilingZero
                | I::SingletonGenerationRejectedAfterPreflight
                | I::SingletonOutputOmitted
                | I::ObligationRecordEncodingFailed
                | I::PackageRefusalAfterSelectedBackend
                | I::ParsedProgramNotRetained
                | I::ProfileCheckFailureCouldNotBeWritten
                | I::RegisteredBackendMissingManifest
                | I::RegisteredBackendMissingToolRecord
                | I::RegisteredToolRecordInvalidJson
                | I::RegisteredToolRecordInvalid
                | I::FslRefusalMissingDiagnostics
                | I::FslStageFault(_) => {}
            }
            let message = invariant.message();
            let names_id = message.match_indices("FR-").any(|(at, _)| {
                message[at + 3..]
                    .chars()
                    .next()
                    .is_some_and(|next| next.is_ascii_digit())
            });
            assert!(!names_id, "{message}");
        }
        assert_eq!(all.len(), 27);
    }
}
