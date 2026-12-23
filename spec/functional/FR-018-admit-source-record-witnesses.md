---
id: FR-018
title: "Admit authentic source-record witnesses"
type: FR
relationships:
  - target: "ix://agent-ix/filament-driver/US-001"
    type: implements
---
# FR-018: Admit authentic source-record witnesses

## Description

The driver SHALL admit source-record witnesses from the immutable FSL Emission
that produced the strictly read IR package, preserving producer authority and
all original native identity and value fields.

## Inputs

The component accepts a genuine FSL Emission, native IR reader evidence, IR
package-reader size limits, and the caller's `Bounds` (value limits and
cancellation) and `StorageBudget` owners.

## Outputs

The public SourceRecordAdmissionErrorCode SHALL expose the exact stable spellings
`read_refused`, `read_incomplete`, `catalog_unavailable`, `join` and `stopped`
through `as_str`, a complete `all` catalog, and exact case-sensitive `from_code`
decoding. Unknown spellings SHALL return None; native payloads remain unchanged.

The component returns an opaque owner containing the exact reader-admitted
package and its native SelectedExactIdentities, or the original typed native
reader refusal, reader incompleteness, catalog failure, reader stop or join
error.

## Behavior

The public admission function SHALL read the emission's own bytes using IR's
public strict reader and native evidence. Ordinary callers supply the emission's
evidence; model-dependent callers extend that original native evidence with the
original domain documents using IR's public insertion API. Native reading, not a
driver trust flag or copied schema reader, validates those documents. The function SHALL obtain source-record
rows only from that same emission's immutable getter. The function SHALL map every
source authority, source identity, qualified declaration segment, structural node,
opaque record key, ordered original declared member name, admitted binding name,
presence, type node, Exact value type, member type and collection layer directly
into the native IR row.
The function SHALL invoke the native source-record join from empty selected
identities under the caller's `Bounds` and `StorageBudget`.
It SHALL NOT mint MemberId, decode opaque Exact values through a wire
schema, reconstruct a plan or runtime environment, or accept caller-created rows
as producer authority. Projection SHALL use the retained package and identities
under the `Bounds` and `StorageBudget` passed to it and retain the native
refusal or stop.

The strict read and the join share the caller's two owners. There are no
separate work, join or projection allowances, and no work is counted. When the
`StorageBudget` cannot hold an allocation, the native operation stops with
`Stop::Physical(PhysicalStop::WorkspaceLimit)`; cancellation stops it with
`Stop::Cancelled` and its original cause. A stop during the strict read has code
`stopped` (FR-018-AC-6). A stop during the join has code `join` and carries the native
`ExactTypeProjectionBoundedError::Stopped`. No owner is returned in either case.

Model-owned identity joining, complete generated-source closure, clock
admission, four-entry reachability and executable Program construction remain
outside this component.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-018-AC-1 | Genuine ordinary source records emitted by public FSL and strictly admitted by IR retain all complete joined native rows and opaque record keys through driver admission/projection, including required, optional and Option fields, recursive/shared types where the owners admit them, and a clock entry's member type and collection layers. | Test |
| FR-018-AC-2 | Native structural, source, member-order, presence, type and name mismatches and foreign rows are refused by the native join, and duplicate rows are refused as conflicting. A zero storage budget stops the join with `WorkspaceLimit`. Counterfactual native-row controls establish structural checks only and never producer authority. | Test |
| FR-018-AC-3 | The public API accepts genuine immutable Emission authority and binds its rows to its own strict reader output; caller-created row structs cannot enter production admission. Native reader refusal and incompleteness remain distinct. | Test |
| FR-018-AC-4 | Projection uses the retained package and native identities under the passed `Bounds` and `StorageBudget`, retaining the original native type and complete source_record_view without schema reconstruction or invented member identities. A zero storage budget returns `Stop::Physical(PhysicalStop::WorkspaceLimit)`. | Test |
| FR-018-AC-5 | The native join of an authentic emission's rows succeeds at the smallest sufficient storage bound. One unit below it returns no identities and stops with `Stop::Physical(PhysicalStop::WorkspaceLimit)` carrying that bound. Cancellation returns `Stop::Cancelled` with its original cause. | Test |
| FR-018-AC-6 | A bounded stop (storage exhaustion or cancellation) raised during the strict read returns code `stopped` carrying the native `Stop`; one raised during the join returns code `join` carrying `ExactTypeProjectionBoundedError::Stopped`; neither returns an owner. | Test |
| FR-018-AC-7 | An operational catalog failure from the strict reader returns code `catalog_unavailable` carrying the native `CatalogReadError` unchanged, distinct from `read_refused` and `read_incomplete`. IR's catalog error has no public constructor and no public input induces it, so the mapping is checked by Inspection of the dispatch in `admit_source_records`. | Inspection |

## Qualification Status

Qualification is partial. `tests/source_record_admission.rs` holds the controls
for these criteria, described in
[TC-032](../test-cases/TC-032-source-record-admission.md).

This independent record component contributes to the source-record slice
of [FR-015](FR-015-prepare-an-admitted-monitor-program.md) and IR-721 AC1 only.
Complete IR-721 AC1 and monitor preparation remain Planned.

## Dependencies

- [FR-015](FR-015-prepare-an-admitted-monitor-program.md) owns complete monitor admission.
- FSL owns immutable Emission producer rows and final emitted identity rekeying.
- IR/model owns strict reading, native record joining and exact projection.
