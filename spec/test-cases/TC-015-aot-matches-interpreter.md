---
id: TC-015
title: "Admit execution provider records through native and process boundaries"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-008
    type: verifies
---
# TC-015: Admit execution provider records through native and process boundaries

## Description

Verify that native and framed process execution reply admission preserve the
owner's typed records and original request indices.

Scope: FR-008-AC-3 through FR-008-AC-5.

## Test Procedure

Exercise the execution exchange carrier through native admission
and a Rust fixture child using the real PL-3 frame reader. Return sparse,
out-of-order item replies and then inject duplicate, unexpected and mismatched
identities, unknown format/identity, a grant ordinal gap, an unequal final
paid snapshot and a missing loss rejected by the owner checker. Use typed
completed, undefined, denied, cancelled and unavailable-preparation fixtures;
also cancel a live process exchange and terminate a child before its result.
For the denied transport fixture, use the logical records of FSpec TC-226
EB-14 (TC-921/FR-263-AC-5): the root of `p(3)` grants one call and the
body-root `and` occurrence is the denied first span. The paid work count is
one, the next charge is one, the attempted total is two, and the limit is one.
This is a fixture of the vector's records; the real checked source and
generated executable comparison remains part of AOT conformance.

Test location: fixture-provider qualification in the Driver and CLI. Real
generator/child execution and interpreter parity require the FSL AOT backend
owned by QSL-1956.

## Expected Results

- AOT/interpreter semantic parity belongs to the FSL ADR-029 EB-5 conformance
  evidence and the QSL-1956 backend implementation.
- Both admission paths retain the same ordered per-item settlements and exact
  owner result, grant, paid-prefix, loss and stop data. Missing items retain
  their index, and malformed bodies never publish an admitted result.
- Caller cancellation prevents publication even if a response arrives during
  cancellation; child termination is a process failure. Preparation failure
  contains no logical grant or stop record. Fixture results are transport
  evidence, not a real-generator parity claim.
