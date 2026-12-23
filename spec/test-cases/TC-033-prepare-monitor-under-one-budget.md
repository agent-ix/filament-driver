---
id: TC-033
title: "Prepare a monitor program from a plan root under one budget"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-019
    type: verifies
---
# TC-033: Prepare a monitor program from a plan root under one budget

## Description

Verify that one genuine FSL plan root, its independent selection and one set of
`Bounds`, `StorageBudget` and `Cancel` owners yield one runtime Program with an
exact `Layout`, or one typed first refusal.

## Test Procedure

1. Produce a plan root for the 20-bit 1 MHz deadline claim and a genuine
   observation progress view. Select the lock, root, clause, subject,
   occurrence, profile, target and time dimension independently, and prepare
   with ample bounds; confirm the driver makes no strict read. Compare every
   `Layout` field with the IR layout context and FSL's and the owner's values.
   Drop the plan root, package and request and build twice (FR-019-AC-1).
2. Observe the retained leases and live storage after each phase. Require every
   later phase to keep the earlier leases, lowering scratch to be released
   before layout, and the leases to live as long as the program or monitor.
   Exercise the one `Budget` that every phase shares: a value-occurrence bound
   equal to a value's size admits it and a bound one below stops with a
   `ValueLimit` cause; live storage reservations, released scratch and the smallest
   sufficient storage bound behave as above and a bound below it stops with a
   storage cause (budget unit tests); complete preparation with a pre-cancelled
   `Deadline` and `Requested` handle returns the original cause and no program
   (FR-019-AC-2).
3. Stop `admit_authority`, `identity_rows` and an adapter with a bound that is
   too small; omit the progress view; change the claim and observation
   selection; build the authority row from one authority and read it against
   the package of a second admission of the same root bytes; make `try_new`
   refuse (FR-019-AC-3, FR-019-AC-4).
4. Place defects in two phases at once; set cancellation before each phase
   (FR-019-AC-5).
5. Prepare a plan whose entry reaches a map; change only `PlanId` metadata,
   then only an entry body (FR-019-AC-6).
6. Force an RT construction refusal (FR-019-AC-7).
7. Inspect the public API and source (FR-019-AC-8).
8. Convert every Layout value from a genuine plan; give a time dimension
   unequal to the admitted one; give an unconvertible key (FR-019-AC-9).
9. Inspect the source mapping of disagreeing entry result types
   (FR-019-AC-10).

Tag the tests `#[trace("TC-033", "<criterion id>")]`. Steps 1 to 6 run in
`filament-integration` with released FSL, IR, observation and RT; a hand-built
plan alone receives no credit.

## Expected Results

- Step 1: every field is byte-equal; both builds are independent.
- Step 2: earlier leases stay charged; each exact bound succeeds, one under the value
  bound stops with a value-size cause, a deadline or request cancellation keeps its cause, and one byte
  below it stops with a storage cause and no program.
- Step 3: each FSL or IR refusal arrives unchanged with its stated category;
  the second emission refuses `ForeignEmission`.
- Step 4: the earlier phase wins; cancellation returns `cancelled` with no
  program.
- Step 5: the map's key and value types are in the environment; `PlanId`
  alone does not change `Layout`, a body change changes `Layout.root`.
- Step 6: the refusal is `program` and no program is returned.
- Step 7: one owner set passes through every phase, with no work ledger or work
  counter.
- Step 8: conversions succeed; the mismatched dimension returns
  `target_mismatch`; the key failure returns `projection` with the native
  cause.
- Step 9: disagreeing result types map to `internal`, with no fault-injection seam or
  public closure constructor.
