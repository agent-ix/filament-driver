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
   Codegen check. Read the CLI outcome's basis, cross-check, FSL
   certification and both tool identities. Repeat with the Z3 path omitted
   and with a configured Z3 path whose probe fails. Check that accounting
   retains the primary tool and omits the alternate tool in both cases.
   Check the existing absent-cross-check warning when the Z3 path is omitted.
3. Select the refutable infinite-trace control `always holds(c.value >= 1)`
   on that model. Check the refutation and original locus, and reproduce the
   violation against the retained native evidence.
4. Explicitly select `smt` on an item whose checked form that registration
   does not advertise. Verify the typed unsupported result names the form,
   with no solver start and no fallback to a different engine. Omit
   `linked_smt` and compare the registry and selection with the previous
   command behavior. The optional Z3 executable has no separate descriptor
   in any case.
5. Run an admitted alternate query that never starts, a started alternate
   query that disagrees, and caller interruption after alternate launch
   through ordinary CLI `analyze`. Use the checked solver-process controls
   and publish FSL's settlement through the existing Driver outcome writer.
   Assert that the emitted accounting omits the alternate member for the
   unstarted query and retains the checked identity for disagreement and
   interruption. Compare result settlement to FR-349. The owning Codegen/FSL
   tests also exercise authentication and attempt association.

## Expected Results

- The normal CLI publishes FSL's outcome. The `Counter` item is `proved`,
  with record certification `certified` and certificate `checker`
  `smt-proof` and `accepted` `true`, matching FR-314's `Verified` result.
- The unlimited `Integer` item is `proved` with an inductive basis and
  `cross_check` tool `z3`, verdict `proved`. FSL determines certification.
  `accounting.tool` records the checked cvc5 identity and
  `accounting.cross_check_tool` records the checked Z3 identity. Failed Z3
  probes, omitted Z3 and queries that never start omit the alternate member.
  Disagreement and caller interruption after alternate launch retain it.
- The falsified item is `refuted` with an authentic, native-replayed
  counterexample at its original locus.
- The form-refusal control settles unsupported without launching a solver.
