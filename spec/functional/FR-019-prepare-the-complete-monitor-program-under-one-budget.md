---
id: FR-019
title: "Prepare the complete monitor program from one plan root under one preparation budget"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/FR-015
    type: depends_on
  - target: ix://agent-ix/filament-driver/FR-016
    type: references
  - target: ix://agent-ix/filament-driver/FR-017
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/FR-357
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/FR-358
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/FR-361
    type: depends_on
  - target: ix://agent-ix/filament-contract-ir/AD-010
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-251
    type: depends_on
  - target: ix://agent-ix/filament-contract-runtime/FR-276
    type: depends_on
  - target: ix://agent-ix/filament-contract-runtime/interface_002
    type: depends_on
  - target: ix://agent-ix/filament-observation/FR-004
    type: depends_on
---
# FR-019: Prepare the complete monitor program from one plan root under one preparation budget

## Description

For one preparation request, the driver SHALL create one `Bounds`, one
`StorageBudget` and one `Cancel`, then pass those same owners through authority
admission, row conversion, closure reading, type construction, body lowering,
layout construction and runtime program construction. A caller-selected bound
may stop materialization because a value is too large, a named search or
cardinality bound is reached, storage is exhausted, the deadline expires, or
the request is cancelled. Traversal count and work units SHALL NOT be a
termination criterion.

The driver SHALL retain storage leases for every allocation that remains live
in the returned program. Scratch storage becomes available only after the
scratch allocation is dropped. The resulting `PreparedMonitorProgram` owns the
runtime `Program` and its leases together; building a monitor transfers that
owner into `PreparedMonitor`. No bare Program or Monitor may outlive its
associated leases.

The request consumes a genuine FSL `PlanRoot`, its independent authority
selection, progress view and validation caps, the expected base Time dimension,
the value/storage bounds and cancellation owner. It does not accept a caller
constructed package, witness rows, program parts, type environment, body or
callback. FSL owns strict root admission and IR owns closure joins. The driver
does not repeat those reads or create a compatibility route.

## Failure behavior

The first refusal in phase order is returned with its typed cause. A value or
search bound refusal remains typed, a storage refusal identifies storage,
deadline and cancellation remain distinct stops, semantic selection refusals
remain selection failures, projection refusals remain projection failures,
unsupported operations retain their source locus, and runtime construction
refusals retain the native `ProgramRefusal`. A refusal returns no program and
does not erase earlier request consumption.

## Phases

1. Create the request owners and admit the FSL plan root.
2. Validate the independent subject, occurrence, clock and target selection.
3. Read identity/equality rows and selected source adapters from the admitted
   emission under the same owners.
4. Read the selected IR closure and derive the canonical type environment.
5. Lower the reached bodies and helper closure, preserving original identities.
6. Derive the runtime layout from the admitted authority and closure.
7. Construct the runtime Program under the same bounds and storage owner.

Every bounded allocation is charged before allocation. Value bounds apply to
actual materialized value size; named search and cardinality bounds apply to
the corresponding lookup or collection size. The driver does not add a
traversal counter, work meter, work limit, or work-exhausted outcome.

## Acceptance criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-019-AC-1 | A genuine admitted plan root produces a program whose layout preserves the admitted root, entry identities, lock, clock/order/progress associations, exact tick premises and capacities. Building succeeds after admission inputs are dropped. | Test |
| FR-019-AC-2 | One request-scoped `Bounds`, `StorageBudget` and `Cancel` owner is reused through every phase. The driver's own bounds are the value-occurrence and storage bounds of `MonitorPreparationLimits`; each succeeds at its exact size and stops at one over with its own typed cause. Native search and cardinality stops raised by FSL or IR under the shared owner are returned unchanged (FR-019-AC-3, FR-019-AC-4); the driver has no separate search bound. Retained leases remain charged across later phases and while the returned program or monitor is alive. Deadline and cancellation retain their typed causes. No work counter controls termination. | Test |
| FR-019-AC-3 | FSL authority, identity-row, equality-row and adapter refusals retain their native cause and map to the correct outer category. | Test |
| FR-019-AC-4 | IR authority and closure refusals retain their native selection or projection category and locus. | Test |
| FR-019-AC-5 | When multiple phases can refuse, the first phase's refusal wins. Pre-cancellation returns the original cause and no program. | Test |
| FR-019-AC-6 | Reached source records, tuples, collections and unions reach the canonical type environment with their admitted shapes and identities. A changed PlanId does not change the layout; a changed entry body changes its root. | Test |
| FR-019-AC-7 | Runtime construction uses the same bounds/storage owners and returns the native typed refusal without a partial program. | Test |
| FR-019-AC-8 | Inspection finds one request owner pair passed through admission, lowering and retained construction; no private work ledger, work counter, compatibility path, duplicate strict read or second meter exists. | Inspection |
| FR-019-AC-9 | Layout conversion preserves the admitted Time dimension. A mismatched dimension is a typed target refusal; an invalid key is a typed projection refusal. | Test |
| FR-019-AC-10 | Disagreeing entry result types are rejected as an internal invariant; no public fault-injection seam is added. | Inspection |

## Dependencies

- FSL FR-251 owns `PlanRoot`, authority admission and producer rows.
- IR FR-357, FR-358 and FR-361 own closure, equality and clock reads.
- Runtime FR-276 and interface-002 own `ProgramParts`, construction and build.
- Observation FR-004 owns the admitted progress view.
- TC-033 defines genuine producer evidence for complete preparation.
