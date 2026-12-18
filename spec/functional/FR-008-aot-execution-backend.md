---
id: FR-008
title: "Admit execution provider records"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-spec-language/ADR-029
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-1059
    type: depends_on
---
# FR-008: Admit execution provider records

## Description

When an execution provider answers an admitted request, the driver SHALL
preserve its typed records and admit them against their original requested
entries before publication.

## Inputs

- Current request indices, prepared entry identities, and owner-admitted
  inputs with their initial paid snapshots.
- The typed reply, owning evaluator's record admission check and the caller's
  cancellation handle.

## Outputs

- Request-ordered admitted evaluation or preparation records and missing
  terminal records, or a typed exchange admission failure.

## Behavior

- FSL ADR-029 EB-1 through EB-6 and EB-8 and FSL FR-1059 own the execution
  seam, checked-only admission, interpreter parity, AOT backend, preparation,
  toolchain and engine selection semantics. The transport receives the
  owner's already admitted entry and result records.
- The execution-provider adapter SHALL join each reply to the current
  request index and prepared entry identity. It SHALL use one versioned
  execution exchange body, `filament.execution-provider/v1`, in native and
  PL-3 framed process exchanges. The body carries the sole accounting
  identity `filament.value.accounting/v2`; an unknown format or identity
  refuses the body before admission. The identity never selects a schedule.
- For an evaluated item, the adapter SHALL preserve the ordered successful
  grant records, their paid snapshots, the final paid snapshot, the typed
  result or stop record and its losses. The final prefix length SHALL equal
  the number of successful grants, each grant ordinal SHALL be consecutive
  from zero, and the final snapshot SHALL equal the last grant snapshot
  (or the initial snapshot for an empty prefix). The owning evaluator SHALL
  validate the complete typed records, including the actual counter charges,
  source occurrences, stop cause and losses, before admission. The adapter
  does not recreate the accounting schedule or infer omitted records.
- The adapter SHALL refuse duplicate, unexpected or mismatched item
  identities and malformed records before publishing any result in that
  body. It SHALL retain a missing item as a missing-terminal-record failure
  at its original request index. A caller cancellation observed before
  publication SHALL prevent the body from settling; a process exchange
  uses the host cancellation and reaping contract. A preparation failure
  remains a distinct item variant with no logical grant or stop record.

## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-008-AC-3 | Out-of-order native or process replies join by request index and exact entry identity; missing items have a missing-terminal failure in request order; duplicate, unexpected or mismatched items and bodies with unknown format or accounting identity are refused. | Test (TC-015) |
| FR-008-AC-4 | A body with consecutive grants, an exact final paid prefix and owner-admitted outcome, stop and losses retains those records unchanged; an ordinal gap, unequal final snapshot or owner rejection (including injected loss) refuses the complete body before publication. | Test (TC-015) |
| FR-008-AC-5 | Caller cancellation or early child termination cannot publish an evaluation from a process response; an owner-admitted logical stop and an unavailable preparation remain distinct result variants. Fixture child exchanges exercise this adapter independently of real AOT generation. | Test (TC-015) |

## Dependencies

- FSL ADR-029 EB-1 through EB-6 and EB-8 define the execution and parity
  contract; FSL FR-1059 defines the AOT backend and preparation boundary.
  FSpec FR-306 defines cross-backend conformance evidence.
- [TC-015](../test-cases/TC-015-aot-matches-interpreter.md).
