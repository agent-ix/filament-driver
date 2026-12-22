// SPDX-License-Identifier: AGPL-3.0-or-later
//! Authentic FSL source-record witnesses joined to their own strict IR admission.

use filament_contract_model::{
    CheckedNodeId, CheckedPackageDispatchResult, CheckedPackageEvidence,
    CheckedPackageHostAllocationFailed, CheckedPackageIncomplete, CheckedPackageReadLimits,
    CheckedPackageRefusal, CheckedPackageV2, ExactTypeProjection, ExactTypeProjectionBoundedError,
    SelectedExactIdentities, SelectedSourceRecordMemberRow, SelectedSourceRecordRow,
};
use fsl_package_base::Emission;

use filament_exact::{Bounds, StorageBudget};

/// Stable disposition of an independent source-record admission failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceRecordAdmissionErrorCode {
    /// Strict IR reading refused the emission.
    ReadRefused,
    /// Strict IR reading stopped at a reader limit.
    ReadIncomplete,
    /// The owner operation catalog could not be acquired.
    CatalogUnavailable,
    /// Host allocation failed during strict package reading.
    Internal,
    /// Native source-record joining failed or exhausted its allowance.
    Join,
    /// Caller cancellation or storage stopped the bounded operation.
    Stopped,
}

impl SourceRecordAdmissionErrorCode {
    /// Stable machine-readable spelling, independent of diagnostic rendering.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadRefused => "read_refused",
            Self::ReadIncomplete => "read_incomplete",
            Self::Join => "join",
            Self::Stopped => "stopped",
            Self::CatalogUnavailable => "catalog_unavailable",
            Self::Internal => "internal",
        }
    }

    /// Every top-level category exposed by source-record admission.
    pub const fn all() -> &'static [Self] {
        &[
            Self::ReadRefused,
            Self::ReadIncomplete,
            Self::CatalogUnavailable,
            Self::Internal,
            Self::Join,
            Self::Stopped,
        ]
    }

    /// Decode an exact stable spelling; unknown or differently cased text is absent.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::all()
            .iter()
            .copied()
            .find(|candidate| candidate.as_str() == code)
    }
}

/// Original owner payload from strict reading or native source-record joining.
#[derive(Debug, thiserror::Error)]
pub enum SourceRecordAdmissionError {
    /// The strict reader's original refusal.
    #[error("source-record package read refused: {0:?}")]
    ReadRefused(Box<CheckedPackageRefusal>),
    /// The strict reader's original incomplete result.
    #[error("source-record package read incomplete: {0:?}")]
    ReadIncomplete(CheckedPackageIncomplete),
    /// The original operational catalog failure.
    #[error(transparent)]
    CatalogUnavailable(filament_contract_model::CatalogReadError),
    /// Host allocation failed during strict package reading.
    #[error("source-record package host allocation failed: {0:?}")]
    HostAllocationFailed(CheckedPackageHostAllocationFailed),
    /// The native join's original error, including resource cause and source locus.
    #[error("source-record witness join failed: {0}")]
    Join(#[source] ExactTypeProjectionBoundedError),
    /// The caller's original bounded execution stop.
    #[error("source-record admission stopped: {0}")]
    Stopped(filament_exact::Stop),
}

impl SourceRecordAdmissionError {
    /// Stable classification without inspecting diagnostic text.
    pub fn code(&self) -> SourceRecordAdmissionErrorCode {
        match self {
            Self::ReadRefused(_) => SourceRecordAdmissionErrorCode::ReadRefused,
            Self::ReadIncomplete(_) => SourceRecordAdmissionErrorCode::ReadIncomplete,
            Self::Join(_) => SourceRecordAdmissionErrorCode::Join,
            Self::Stopped(_) => SourceRecordAdmissionErrorCode::Stopped,
            Self::CatalogUnavailable(_) => SourceRecordAdmissionErrorCode::CatalogUnavailable,
            Self::HostAllocationFailed(_) => SourceRecordAdmissionErrorCode::Internal,
        }
    }
}

/// Source-record identities authenticated by one immutable producer emission.
///
/// This component establishes no model-owned identities, executable closure,
/// clock association or complete monitor preparation. Later preparation must reuse
/// this exact admitted instance; it cannot rebind these rows to another package.
/// Its owned package is the exact strict-reader output against which its private identities were joined.
pub struct AdmittedSourceRecords {
    package: Box<CheckedPackageV2>,
    identities: SelectedExactIdentities,
}

impl AdmittedSourceRecords {
    /// The original strict-reader output for these producer witnesses.
    pub fn package(&self) -> &CheckedPackageV2 {
        &self.package
    }

    /// Complete native joined rows, retaining producer order within each row.
    pub fn rows(&self) -> impl Iterator<Item = &SelectedSourceRecordRow> {
        self.identities.source_record_rows()
    }

    /// Project an independently selected node using this owner's authentic rows.
    ///
    /// `bounds` and `storage` are the request's shared owners.
    /// The original bounded projection stop or refusal is preserved.
    pub fn project(
        &self,
        node: &CheckedNodeId,
        bounds: &Bounds,
        storage: &StorageBudget,
    ) -> Result<ExactTypeProjection, ExactTypeProjectionBoundedError> {
        self.package
            .project_exact_type_bounded(node, &self.identities, bounds, storage)
    }
}

/// Strictly read an authentic emission and join its complete source-record rows.
///
/// `evidence` is IR's native reader input. Ordinary callers pass the emission's
/// evidence; model-dependent callers extend it with original domain documents
/// through the native insertion API. IR validates those inputs.
///
/// IR owns reader size limits. The caller's value and storage owners are
/// shared with both strict reading and the native join.
/// No caller-created row or separately admitted package supplies authority.
pub fn admit_source_records(
    emission: &Emission,
    evidence: &CheckedPackageEvidence,
    read_limits: CheckedPackageReadLimits,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<AdmittedSourceRecords, SourceRecordAdmissionError> {
    let package = match filament_contract_model::read_checked_package_bounded(
        emission.package().bytes(),
        read_limits,
        evidence,
        bounds,
        storage,
    ) {
        CheckedPackageDispatchResult::AdmittedV2(package) => package,
        CheckedPackageDispatchResult::Refused(error) => {
            return Err(SourceRecordAdmissionError::ReadRefused(Box::new(error)));
        }
        CheckedPackageDispatchResult::CatalogUnavailable(error) => {
            return Err(SourceRecordAdmissionError::CatalogUnavailable(error));
        }
        CheckedPackageDispatchResult::HostAllocationFailed(failure) => {
            return Err(SourceRecordAdmissionError::HostAllocationFailed(failure));
        }
        CheckedPackageDispatchResult::Incomplete(error) => {
            return Err(SourceRecordAdmissionError::ReadIncomplete(error));
        }
        CheckedPackageDispatchResult::Stopped(stop) => {
            return Err(SourceRecordAdmissionError::Stopped(stop));
        }
    };
    let rows = emission
        .selected_source_record_rows()
        .iter()
        .map(|row| SelectedSourceRecordRow {
            structural_node: row.structural_node.clone(),
            source_authority: row.source_authority.clone(),
            source_identity: row.source_identity.clone(),
            qualified_declaration: row.qualified_declaration.clone(),
            record_key: row.record_key.clone(),
            members: row
                .members
                .iter()
                .map(|member| SelectedSourceRecordMemberRow {
                    original_member_identity: member.original_member_identity.clone(),
                    admitted_name: member.admitted_name.clone(),
                    presence: member.presence,
                    type_node: member.type_node.clone(),
                    value_type: member.value_type.clone(),
                    member_type: member.member_type.clone(),
                    collections: member.collections.clone(),
                })
                .collect(),
        });
    let identities = SelectedExactIdentities::empty()
        .with_source_record_rows_bounded(&package, rows, bounds, storage)
        .map_err(SourceRecordAdmissionError::Join)?;
    Ok(AdmittedSourceRecords {
        package,
        identities,
    })
}
