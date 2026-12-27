---
id: TC-015
title: "Invoke AOT with current checked request inputs"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-008
    type: verifies
---
# TC-015: Invoke AOT with current checked request inputs

## Description

Verify that the driver dispatches an AOT-selected request to FSL's AOT
backend with the checked package and settings from that request and preserves
the backend's typed result.

Scope: FR-008-AC-1 through FR-008-AC-3.

## Test Procedure

1. Use a recording boundary for backend construction and invocation. Submit
   a source request with selected entries, limits, a cancellation handle
   and a named toolchain. Repeat with the strict handoff of the same
   emitted package. Compare the observed generator input and backend
   invocation with each request's admitted package and selected occurrences.
2. Have the backend return a typed evaluation, a typed preparation failure,
   and a fault for an unavailable prepared executable. Record all engine
   calls. Attempt to supply a standalone provider artifact and observe the
   build boundary.
3. Run the Driver-host FR-567 qualification with the production linked
   generator, an explicit toolchain, the selected FR-563 corpus and generated
   units, and the interpreter reference. Check completed values, typed
   refusals and logical stops. Run a controlled comparison that changes
   exactly one generated evaluation.

Test location: planned driver/AOT boundary tests.

## Expected Results

- The AOT backend is constructed with the linked generator and the named
  toolchain. The generator receives the exact admitted package bytes and
  occurrence binding. The execution seam receives the current checked
  package, entries, limits and cancellation input.
- The driver's result equals the backend's typed evaluation or typed
  preparation failure, including the typed fault when the prepared
  executable is unavailable.
- The driver makes no interpreter or alternate-engine call after either
  failure.
- A standalone provider artifact does not reach the build boundary.
- The production comparison reports positive counts for corpus and generated
  units and no findings. The control records the changed case and mismatch
  under FR-563 and fails.
