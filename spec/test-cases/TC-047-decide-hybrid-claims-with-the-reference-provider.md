---
id: TC-047
title: "Decide hybrid claims with FSL's reference provider through fsl analyze"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-022
    type: verifies
---
# TC-047: Decide hybrid claims with FSL's reference provider through fsl analyze

## Description

Verify that `fsl analyze` always registers FSL's reference hybrid provider, so
a hybrid claim gets FSL's own verdict with no external provider installed, and
that a configured external hybrid provider still routes when an item names it.
Scope: FR-022-AC-11.

## Test Procedure

1. Copy FSL's `examples/hybrid-braking` folder (`braking.native`,
   `slow-enough.analyze.json`, `too-slow.analyze.json`) into a per-test folder.
2. Run `fsl analyze slow-enough.analyze.json --format json` with no
   `--provider-config`.
3. Run `fsl analyze too-slow.analyze.json --format json` with no
   `--provider-config`.
4. Write a `--provider-config` starting a fixture
   process provider whose `hello` advertises (`temporal-satisfaction`,
   `unbounded`) with `dynamics` `["hybrid"]` and that answers `delta-complete`
   `unsat` covering horizon 10 with certification `trusted`. Run three variants
   of the slow-enough request with it: the item naming the fixture's backend, the item naming
   `fsl-hybrid-reference`, and the item naming no backend. Then run the
   request with a fixture whose `hello` advertises only
   (`temporal-satisfaction`, `bounded`).
5. Request `"evidence": "checked"` for the reference provider's `SlowEnough` claim.

Test the reference and process provider cases in `fsl-cli/tests/frontend_cli.rs`.

## Expected Results

- Step 2 returns one `proved` item with `uncertified`, `not-checked`, backend
  `fsl-hybrid-reference`, category `success` and exit 0. The registry lists
  `fsl-hybrid-reference` and `en-1`.
- Step 3 returns one `refuted` item with its concrete counterexample, `not-checked`,
  backend `fsl-hybrid-reference`, category `violation` and exit 10. Both ordinary
  requests omit independent evidence.
- Step 4: the fixture-named item is sent to the provider as one FR-447 request
  and settles `proved`, `bounded-solver`, `trusted`, naming the fixture
  backend, exit 0, with no `ambiguous-backend`;
  the reference-named item settles `proved`, `uncertified`, exit 0; the unnamed
  item settles `invalid-request`, `invalid_capability`/`ambiguous-backend`,
  naming both backends, exit 20; the `bounded`-only fixture refuses with exit
  20 before any item runs.
- Step 5 returns `proved`, `certified`, `checked`, and the accepted certificate.
