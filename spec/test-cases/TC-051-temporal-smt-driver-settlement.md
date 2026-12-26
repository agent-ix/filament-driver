---
id: TC-051
title: "Settle temporal SMT results with checker evidence through the driver"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-005
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-009
    type: verifies
---
# TC-051: Settle temporal SMT results with checker evidence through the driver

## Description

Verify native `analyze` registration and settlement through the linked SMT
provider. Exercise the certified `Counter` bounded case independently of the
unlimited `Integer` invariant and the native-replayed refutation.

## Test Procedure

1. Invoke `fsl analyze` on the checked-in event-position false-extension
   `Counter` request and source in place, with the caller-named linked SMT
   configuration admitted. The item explicitly selects backend `smt`.
   Codegen supplies the bounded outcome with the FR-314-AC-1
   `BoundedComplete{depth: 3}` certificate through the normal route.
   Inspect the emitted outcome for the selected item and its certificate.
2. On a host with the production memory enforcement, configure real cvc5
   and Z3 in the caller-named provider document. Analyze the infinite-trace
   invariant `always holds(c.value >= 0)` over a model with unlimited
   `value: Integer`, initial value `0` and an increment transition. Use one
   named instance and an increment with no arguments or result. Explicitly
   select `smt` for the item. Check the single `smt` negotiation descriptor
   and its linked engine, their first-party registration and identical
   ownership of the exact capabilities and `obligation_forms`. The adapter
   tool identity is `filament-contract-codegen` at the adapter version.
   Verify same-query invocations for both base and step using the owning
   Codegen check. Read the CLI outcome's basis, cross-check and FSL
   certification. Repeat with the Z3 path omitted and check the existing
   absent-cross-check warning and cvc5 settlement.
3. Select the refutable infinite-trace control `always holds(c.value >= 1)`
   on that model. Check the refutation and original locus, and reproduce the
   violation against the retained native evidence.
4. Explicitly select `smt` on an item whose checked form that registration
   does not advertise. Verify the typed unsupported result names the form,
   with no solver start and no fallback to a different engine. Omit
   `linked_smt` and compare the registry and selection with the previous
   command behavior. The optional Z3 executable has no separate descriptor
   in any case.

## Expected Results

- The normal CLI publishes FSL's outcome. The `Counter` item is `proved`,
  with record certification `certified` and certificate `checker`
  `smt-proof` and `accepted` `true`, matching FR-314's `Verified` result.
- The unlimited `Integer` item is `proved` with an inductive basis and
  `cross_check` tool `z3`, verdict `proved`. FSL determines certification.
- The falsified item is `refuted` with an authentic, native-replayed
  counterexample at its original locus.
- The form-refusal control settles unsupported without launching a solver.
