---
id: FR-008
title: "Invoke the selected AOT execution backend"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-spec-language/ADR-029
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-1059
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-563
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-567
    type: references
---
# FR-008: Invoke the selected AOT execution backend

## Description

When an execution request selects linked AOT, the driver SHALL construct
FSL's `fsl-aot` with the current request's trusted linked generator and
caller-named toolchain. The driver SHALL pass the request's checked package
and selected entries to the execution seam. The driver SHALL return the
backend's typed result or failure without substituting another engine.

## Inputs

- The checked package and selected entries produced by the current request.
- The same invocation's typed emitted package or strictly admitted handoff
  and its exact original bytes, with the admitted dependency closure.
- The selected AOT engine, preparation and value limits, cancellation
  input and caller-named build toolchain.

## Outputs

- The AOT backend's typed evaluation results or typed preparation failures.

## Behavior

- FSL ADR-029 EB-1 through EB-6 and EB-8 own the execution seam, checked-only
  admission, interpreter parity, AOT preparation and engine selection
  semantics.
- The driver SHALL bind the typed package evidence and exact bytes to the
  checked package and closure for the current invocation as FR-1059 states.
  The driver SHALL supply the real linked generator that composes FSL
  typed-plan lowering with CG Rust crate rendering. The driver SHALL use
  only generator output returned during that preparation for the build.
- The driver SHALL pass the current request's checked package, selected
  entries, limits and cancellation input to the AOT execution seam. The
  backend instance carries the toolchain selected under FR-004.
- The driver SHALL propagate the backend's typed results and failures
  unchanged without retrying another execution engine.
- The Driver qualification host SHALL run FSL FR-563 with the production
  generator composition, the explicit FR-1059 toolchain and the interpreter
  reference under the host selection required by FSL FR-567.
- The report SHALL retain the corpus and generated-unit comparisons and
  findings under FR-563. An FSL-only fixture-generator run supplies separate
  evidence.

## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-008-AC-1 | A linked AOT request constructs the backend with the real generator and named toolchain. Recording both source and admitted-package routes shows that the generator receives the exact package bytes and occurrence binding for that request, and the backend receives its checked package, selected entries, limits and cancellation input. A standalone provider artifact cannot authorize a build. | Test |
| FR-008-AC-2 | The driver returns the backend's typed results and preparation failures unchanged and does not invoke another engine after an AOT failure. | Test |
| FR-008-AC-3 | Driver-host qualification through the linked generator and named toolchain reports the positive compared counts for the selected FR-563 corpus and generated units with no finding against the interpreter. The run compares completed values, typed refusals and logical stops using FR-563's equivalence and reports the expected finding and nonzero result when a control deliberately changes one generated evaluation. An FSL-only fixture-generator report does not satisfy this criterion. | Test |

## Dependencies

- FSL ADR-029 EB-1 through EB-6 and EB-8 define the execution and parity
  contract; FSpec FR-306 defines cross-backend conformance evidence.
- [TC-015](../test-cases/TC-015-aot-matches-interpreter.md).
