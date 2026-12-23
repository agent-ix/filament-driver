---
id: TC-032
title: "Admit immutable source-record producer witnesses"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-018
    type: verifies
---
# TC-032: Admit immutable source-record producer witnesses

## Description

Verify the independent [FR-018](../functional/FR-018-admit-source-record-witnesses.md)
source-record component using authentic ordinary FSL source and native IR joins.
No monitor Program, clock or complete closure is inferred from this component.

## Test Procedure

1. Parse, check and emit ordinary Point, Tagged and recursive Tree declarations
   through public FSL lifecycle operations. Tagged includes a nested shared
   Point type, an optional Boolean field and a required Option<Integer> field.
   Tree includes bounded recursive Sequence<Tree> and Option<Tree> fields.
2. Call the public driver component with the unmodified immutable Emission.
   Compare every complete native joined row with the original producer row:
   source identity/authority, qualified declaration, structural node, opaque
   record key and every ordered member identity, name, presence, type node,
   value type, member type and collection layer. Repeat for a record with a
   clock entry.
3. Also emit a genuine final PlanRoot containing ordinary source records via
   public FSL emit_plan_root. Add its original model document through the native
   IR evidence insertion API. Admit its untouched final emission and verify the
   final structural/member type IDs resolve in that exact admitted package.
   Require nonempty producer rows, exact joined/producer count equality and
   complete native-field equality for every row, including generated rows.
   Assert genuine `origin_tick` to `origin` and `amount` to `value` admitted
   binding renames while retaining the original declared member identities.
   Without the required native document evidence, compare the driver refusal
   against the original native reader refusal.
4. Read actual ordinary callable parameter IDs from the admitted package;
   project those parameter types through the driver owner. Compare native
   Composite keys and complete source_record_view rows. Require a native refusal
   without witnesses and a `WorkspaceLimit` stop with a zero storage budget.
   Drop the emission and retain the owned native rows.
5. Join the admitted rows through IR's native join with a zero storage budget,
   then find the smallest storage bound at which the join completes. Run at that
   bound and one unit below it, and with a cancelled request. Compare a zero
   reader byte limit's error with the native reader's incomplete payload.
6. Separately mutate cloned native rows as counterfactual structural controls:
   foreign source/declaration, missing/reordered members, wrong presence/type,
   empty original field name or wrong admitted name, duplicate rows, and rows from a genuine
   independently emitted foreign package. Exercise IR's native join directly.
   These controls cannot enter the public producer-authority API and confer no
   authentication on caller-created opaque keys or value types.
7. Round-trip every error code through `as_str` and `from_code`, and reject
   unknown and differently cased spellings.
8. Call the public driver component with a cancelled request and with a zero
   storage budget, then cancel at each successive cancellation poll until the
   stop lands in the join (FR-018-AC-6).
9. Inspect the dispatch in `admit_source_records` for the reader's catalog
   failure (FR-018-AC-7).

## Expected Results

The immutable producer rows join to their exact strict-reader package and
project with their original opaque Exact keys and complete native record views.
Required/optional presence stays independent of Option value type. Structural
counterfactuals return native mismatch or conflict refusals. A storage bound
that is too small stops with
`Stop::Physical(PhysicalStop::WorkspaceLimit)` carrying that bound, and
cancellation stops with its original cause. Neither returns a partial result.
The join reports no work count, and no MemberId is invented for source records.
A stop during the strict read has code `stopped`, and a stop during the join has
code `join`; neither returns an owner. A catalog failure has code
`catalog_unavailable` and carries the native error unchanged.
