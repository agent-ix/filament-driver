---
type: master-requirements
name: filament-driver
org: agent-ix
component_type: rust-lib
implementation_language: rust
standards_alignment:
  - iso-iec-ieee-29148
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: contains
  - target: ix://agent-ix/filament-driver/AD-001
    type: contains
  - target: ix://agent-ix/filament-driver/TM-001
    type: contains
  - target: ix://agent-ix/filament-driver/FR-001
    type: contains
  - target: ix://agent-ix/filament-driver/FR-002
    type: contains
  - target: ix://agent-ix/filament-driver/FR-003
    type: contains
  - target: ix://agent-ix/filament-driver/FR-004
    type: contains
  - target: ix://agent-ix/filament-driver/FR-005
    type: contains
  - target: ix://agent-ix/filament-driver/FR-006
    type: contains
  - target: ix://agent-ix/filament-driver/FR-007
    type: contains
  - target: ix://agent-ix/filament-driver/FR-008
    type: contains
  - target: ix://agent-ix/filament-driver/FR-009
    type: contains
  - target: ix://agent-ix/filament-driver/FR-010
    type: contains
  - target: ix://agent-ix/filament-driver/FR-011
    type: contains
  - target: ix://agent-ix/filament-driver/FR-012
    type: contains
  - target: ix://agent-ix/filament-driver/FR-013
    type: contains
  - target: ix://agent-ix/filament-driver/FR-014
    type: contains
  - target: ix://agent-ix/filament-driver/FR-015
    type: contains
  - target: ix://agent-ix/filament-driver/FR-019
    type: contains
  - target: ix://agent-ix/filament-driver/FR-020
    type: contains
  - target: ix://agent-ix/filament-driver/FR-021
    type: contains
  - target: ix://agent-ix/filament-driver/FR-022
    type: contains
  - target: ix://agent-ix/filament-driver/FR-023
    type: contains
  - target: ix://agent-ix/filament-driver/FR-024
    type: contains
  - target: ix://agent-ix/filament-driver/FR-025
    type: contains
  - target: ix://agent-ix/filament-driver/FR-026
    type: contains
  - target: ix://agent-ix/filament-driver/FR-027
    type: contains
  - target: ix://agent-ix/filament-driver/FR-028
    type: contains
  - target: ix://agent-ix/filament-driver/FR-029
    type: contains
  - target: ix://agent-ix/filament-driver/FR-030
    type: contains
  - target: ix://agent-ix/filament-driver/FR-032
    type: contains
  - target: ix://agent-ix/filament-driver/TC-033
    type: contains
  - target: ix://agent-ix/filament-driver/TC-034
    type: contains
  - target: ix://agent-ix/filament-driver/TC-035
    type: contains
  - target: ix://agent-ix/filament-driver/TC-036
    type: contains
  - target: ix://agent-ix/filament-driver/TC-037
    type: contains
  - target: ix://agent-ix/filament-driver/TC-038
    type: contains
  - target: ix://agent-ix/filament-driver/TC-039
    type: contains
  - target: ix://agent-ix/filament-driver/TC-042
    type: contains
  - target: ix://agent-ix/filament-driver/TC-045
    type: contains
  - target: ix://agent-ix/filament-driver/TC-050
    type: contains
  - target: ix://agent-ix/filament-driver/TC-052
    type: contains
  - target: ix://agent-ix/filament-driver/TC-053
    type: contains
  - target: ix://agent-ix/filament-driver/TC-054
    type: contains
  - target: ix://agent-ix/filament-driver/TC-001
    type: contains
  - target: ix://agent-ix/filament-driver/TC-002
    type: contains
  - target: ix://agent-ix/filament-driver/TC-003
    type: contains
  - target: ix://agent-ix/filament-driver/TC-004
    type: contains
  - target: ix://agent-ix/filament-driver/TC-005
    type: contains
  - target: ix://agent-ix/filament-driver/TC-006
    type: contains
  - target: ix://agent-ix/filament-driver/TC-007
    type: contains
  - target: ix://agent-ix/filament-driver/TC-008
    type: contains
  - target: ix://agent-ix/filament-driver/TC-009
    type: contains
  - target: ix://agent-ix/filament-driver/TC-010
    type: contains
  - target: ix://agent-ix/filament-driver/TC-011
    type: contains
  - target: ix://agent-ix/filament-driver/TC-012
    type: contains
  - target: ix://agent-ix/filament-driver/TC-013
    type: contains
  - target: ix://agent-ix/filament-driver/TC-014
    type: contains
  - target: ix://agent-ix/filament-driver/TC-015
    type: contains
  - target: ix://agent-ix/filament-driver/TC-016
    type: contains
  - target: ix://agent-ix/filament-driver/TC-017
    type: contains
  - target: ix://agent-ix/filament-driver/TC-018
    type: contains
  - target: ix://agent-ix/filament-driver/TC-019
    type: contains
  - target: ix://agent-ix/filament-driver/TC-020
    type: contains
  - target: ix://agent-ix/filament-driver/TC-021
    type: contains
  - target: ix://agent-ix/filament-driver/TC-022
    type: contains
  - target: ix://agent-ix/filament-driver/TC-023
    type: contains
  - target: ix://agent-ix/filament-driver/TC-024
    type: contains
  - target: ix://agent-ix/filament-driver/TC-025
    type: contains
  - target: ix://agent-ix/filament-driver/TC-026
    type: contains
  - target: ix://agent-ix/filament-driver/TC-027
    type: contains
  - target: ix://agent-ix/filament-driver/TC-028
    type: contains
  - target: ix://agent-ix/filament-driver/TC-029
    type: contains
---
# Master Requirements Specification

## filament-driver

## 1. Purpose

`filament-driver` is the downstream driver library and the owner of the one
user-facing `fsl` binary for the checked request lifecycle. It coordinates
FSL, IR and CG operations while leaving each upstream's domain policy with
that owner. This specification reconciles the driver scope formerly tracked
under IR-351 as IR-527.

## 2. Scope

### 2.1 In Scope

The driver orchestrates checked compile and package handoff, backend
registration and negotiation, routing, generation, execution, replay, and
terminal outcome recording. It provides one command line across the lifecycle
operations defined by FSL ADR-029. Driver operations own `prove` and
`generate`; the remaining lifecycle operations delegate to their typed FSL
library entries.

FSL owns lifecycle policy and the `filament-outcome/1`, diagnostic, exit-category
and operation contracts. The driver preserves those typed outcomes and uses
FSL's `Category::exit_code` as the sole category-to-process exit mapping.
FR-002 routes that numeric result through `ix_cli_kit::exit::caller_exit_code`,
which preserves every value except reserved code `5`; the CLI handles that
error as a FSL category-mapping invariant failure. The CLI continues to own
argv parsing. Adoption of ix-cli-kit's `streams`, `json` and `version` modules
is required by FR-002 and remains open under IR-607; if the CLI adds
configuration resolution, it will use the kit's `config` module. The kit's
feature-gated `secrets` module is outside the driver's adoption scope.

Planned until IR-721 lands: FR-015 adds the library handoff from an
independently selected admitted monitor root to RT's retained executable owner.
It does not add monitor syntax, a temporal evaluator, another CLI operation or
a second runtime representation. Producer qualification and runtime execution
remain separate obligations. The partial native-subject API
`admit_monitor_final_subject` consumes FSL PR #2395's original-subject to
final-declaration lookup and exposes a private-field selection capability
(FR-015-AC-15). Its clock continuation still requires native clock admission;
the healthy Timed model-time read is exercised, while complete runtime
preparation remains Planned.

### 2.2 Out of Scope

- FSL syntax, checking, replay semantics, plugin protocol, cache policy and
  execution-backend semantics; this repository specifies their composition
  according to FSL ADR-029, not replacement contracts. FR-012 specifies the
  driver repository's cache implementation under that upstream cache policy;
  FR-013 specifies the separate driver-repository plugin host under that
  upstream plugin contract; FR-014 specifies `fsl-cli` composition of the
  host and driver-owned process-provider seam.
- IR checked-package admission semantics, and CG negotiation, claim derivation,
  generation, atomic publication and terminal mapping semantics.
- A competing FSL or CG user CLI, a second outcome schema or exit mapping,
  and automatic engine substitution.
- G5b test implementation or gate evidence in this repository. IR-528 owns
  that evidence in `filament-integration`.
- Implementation changes and dependency updates. TC-018 adds the binary process
  boundary case for the merged FR-002 requirement; it does not expand that
  requirement's scope.

## 3. System Overview

The `filament-driver` library sequences FSL, IR and CG calls and builds the
registry value passed to consumers. FR-014 places the one user-facing Cargo
`fsl` binary in the separate `fsl-cli` workspace package. That package
owns the parser, CLI tests and their fixtures, and is a workspace default
member. It composes `filament-driver`, `filament-cache` and `filament-plugin-host`; the
`filament-driver` package remains independent of the cache and host under
FR-001-AC-11, FR-012-AC-13 and FR-013-AC-11. FSL, IR and CG do not depend on
the driver. CLI mechanics and
the cache implementation remain outside the qualified core (FSL ADR-029
CB-3).

## 4. Requirements Architecture

`filament-driver` owns the sequencing across FSL, IR and CG for the checked
request lifecycle. The `fsl-cli` workspace package composes that library
with `filament-cache` and `filament-plugin-host`; the cache and host remain outside
the driver core's dependency closure under FR-001-AC-11, FR-012-AC-13 and
FR-013-AC-11.
IR-527 absorbs the driver spec, architecture, requirements and test-matrix
scope previously tracked by IR-351. The tables index the discrete normative
artifacts; they do not replace their criteria. FR-002 through FR-010 specify
SP-D1 through SP-D9 respectively; FR-012 specifies the downstream cache
implementation; FR-013 specifies the in-repository plugin host; FR-014 specifies the
`fsl-cli` package boundary and its parser and test ownership.

| ID | Title |
|---|---|
| [US-001](usecase/US-001-run-a-checked-request.md) | Run one checked request from source to routed backends |
| [FR-001](functional/FR-001-orchestrate-the-driver-steps.md) | Orchestrate compile, backend conversion, negotiation, routing and generation |
| [FR-002](functional/FR-002-expose-driver-cli-and-outcome-contract.md) | Expose the lifecycle through one driver CLI and outcome contract |
| [FR-003](functional/FR-003-apply-caller-selected-limits.md) | Apply caller-selected lifecycle limits |
| [FR-004](functional/FR-004-select-the-execution-engine.md) | Select the execution engine without substitution |
| [FR-005](functional/FR-005-register-first-party-providers.md) | Register first-party providers through one typed interface |
| [FR-006](functional/FR-006-host-provider-plugins.md) | Route negotiated items to process providers |
| [FR-007](functional/FR-007-cache-results-by-content-identity.md) | Integrate eligible operations through the cache interface |
| [FR-008](functional/FR-008-aot-execution-backend.md) | Admit execution provider records |
| [FR-009](functional/FR-009-settle-execute-and-replay-results.md) | Settle executions after replaying counterexamples |
| [FR-010](functional/FR-010-send-only-bound-items-to-codegen.md) | Send only abstraction-relation-bound items to code generation |
| [FR-011](functional/FR-011-cancel-a-driver-library-operation.md) | Cancel driver lifecycle stages through a caller-owned handle |
| [FR-012](functional/FR-012-implement-the-downstream-content-addressed-cache.md) | Implement the downstream content-addressed cache |
| [FR-013](functional/FR-013-host-process-plugins.md) | Host process providers through a bounded session |
| [FR-014](functional/FR-014-separate-the-user-cli-package.md) | Place the user CLI in a separate workspace package |
| [FR-015](functional/FR-015-prepare-an-admitted-monitor-program.md) | Prepare one admitted monitor program for the runtime (planned until IR-721 lands) |
| [FR-019](functional/FR-019-prepare-the-complete-monitor-program-under-one-budget.md) | Prepare the complete monitor program from one plan root under one preparation budget |
| [FR-020](functional/FR-020-project-requirement-records-into-codegen-input.md) | Project each FSL requirement record into CG's typed routed-generation input |
| [FR-021](functional/FR-021-gate-the-driver-on-the-examples-suite.md) | Gate the driver on the examples suite |
| [FR-022](functional/FR-022-analyze-a-native-analyze-request.md) | Analyze a native-analyze/1 request from the command line |
| [FR-023](functional/FR-023-supply-clock-configurations-with-clocks.md) | Supply clock configurations to compile and run with --clocks |
| [FR-024](functional/FR-024-write-the-checked-package-with-output.md) | Write the checked package to a file with fsl compile --output |
| [FR-025](functional/FR-025-stream-observations-with-fsl-monitor.md) | Stream observations through fsl monitor |
| [FR-026](functional/FR-026-write-the-replay-results-with-fsl-replay.md) | Write the replay outcome document and its text with fsl replay |
| [FR-027](functional/FR-027-write-a-tla-or-lean-export-with-fsl-export.md) | Write a TLA+ or Lean export with fsl export --output and take in target evidence with --evidence |
| [FR-028](functional/FR-028-print-a-minimal-request-with-example.md) | Print a minimal valid request with --example and make request refusals name every defect |
| [FR-029](functional/FR-029-show-a-checked-package-with-fsl-inspect.md) | Take only a checked-package handoff in fsl inspect |
| [FR-030](functional/FR-030-run-the-released-alpha-tutorial-journey-on-macos.md) | Run the released alpha tutorial journey on macOS |
| [FR-032](functional/FR-032-serve-fsl-authoring-over-stdio.md) | Serve FSL authoring over standard I/O |
| [TC-033](test-cases/TC-033-prepare-monitor-under-one-budget.md) | Prepare a monitor program from a plan root under one budget |
| [TC-034](test-cases/TC-034-project-requirement-records-into-codegen.md) | Project FSL requirement records into CG's typed input |
| [TC-035](test-cases/TC-035-examples-suite-gate.md) | Run the examples suite against the workspace-built fsl |
| [TC-036](test-cases/TC-036-analyze-from-the-command-line.md) | Analyze a native-analyze/1 request with the fsl binary |
| [TC-037](test-cases/TC-037-supply-clocks-from-the-command-line.md) | Supply clock configurations with --clocks on compile and run |
| [TC-038](test-cases/TC-038-write-the-checked-package-from-the-command-line.md) | Write the checked package with fsl compile --output |
| [TC-039](test-cases/TC-039-stream-observations-with-fsl-monitor.md) | Stream observations with the fsl monitor verb |
| [TC-042](test-cases/TC-042-write-the-replay-results-from-the-command-line.md) | Write the replay outcome document and its text with fsl replay |
| [TC-045](test-cases/TC-045-write-a-tla-or-lean-export-from-the-command-line.md) | Write a TLA+ or Lean export with fsl export |
| [TC-050](test-cases/TC-050-print-a-request-example-and-name-request-defects.md) | Print a request example and name every request defect |
| [TC-052](test-cases/TC-052-show-a-checked-package-with-fsl-inspect.md) | Refuse every fsl inspect form except --handoff |
| [TC-053](test-cases/TC-053-released-alpha-journey-on-macos.md) | Run the released alpha journey on macOS from an explicit archive |
| [TC-054](test-cases/TC-054-run-an-fsl-language-server-session.md) | Run an FSL language server session |
| [TC-001](test-cases/TC-001-steps-run-in-order.md) | The steps run in ADR-011 T-13 order |
| [TC-002](test-cases/TC-002-unknown-backend-refusal.md) | An unknown `BackendId` refuses the run before negotiation |
| [TC-003](test-cases/TC-003-route-after-negotiation.md) | `route` runs after negotiation, for `supported` items only |
| [TC-004](test-cases/TC-004-command-level-refusals.md) | Command-level refusals are typed |
| [TC-005](test-cases/TC-005-dependency-edges.md) | The dependency edges match ADR-011 §6.1 and §7.1 |
| [TC-006](test-cases/TC-006-generation-through-cg.md) | E5 admits the emitted package and CG generates for the routed items |
| [TC-007](test-cases/TC-007-generation-refusals.md) | Generation refusals are typed |
| [TC-008](test-cases/TC-008-missing-import-refusal.md) | A missing import or an unknown header profile refuses at compile |
| [TC-009](test-cases/TC-009-cli-outcome-and-exit-contract.md) | Exercise CLI verbs, outcome documents and exit codes |
| [TC-010](test-cases/TC-010-caller-selected-limits.md) | Apply explicit lifecycle limits and preserve limit outcomes |
| [TC-011](test-cases/TC-011-execution-engine-selection.md) | Select only the requested execution engine |
| [TC-012](test-cases/TC-012-first-party-provider-interface.md) | Register and invoke a first-party provider through Provider |
| [TC-013](test-cases/TC-013-plugin-host-protocol-and-failures.md) | Dispatch process-provider results through the driver |
| [TC-014](test-cases/TC-014-cache-content-identity-and-validation.md) | Exercise driver calls through a recording cache interface |
| [TC-015](test-cases/TC-015-aot-matches-interpreter.md) | Admit execution provider records through native and process boundaries |
| [TC-016](test-cases/TC-016-execute-replay-and-terminal-records.md) | Settle one terminal record per item after replay |
| [TC-017](test-cases/TC-017-only-bound-items-reach-codegen.md) | Send only abstraction-relation-bound items to code generation |
| [TC-018](test-cases/TC-018-binary-process-boundary.md) | Preserve the FSL outcome at the binary process boundary |
| [TC-019](test-cases/TC-019-library-cancellation-and-source-release.md) | Propagate library cancellation and retain bounded checked-unit source |
| [TC-020](test-cases/TC-020-cache-content-identity.md) | Derive cache identity from meaning inputs and manifest content |
| [TC-021](test-cases/TC-021-cache-entry-integrity-and-policy.md) | Reject invalid cache entries and excluded values |
| [TC-022](test-cases/TC-022-cache-storage-bounds-and-concurrency.md) | Keep cache writes atomic and within the caller's size limit |
| [TC-023](test-cases/TC-023-plugin-session-and-admission.md) | Start a plugin session and admit hello before requests |
| [TC-024](test-cases/TC-024-plugin-frames-and-failure-identity.md) | Enforce plugin framing and preserve typed failures |
| [TC-025](test-cases/TC-025-plugin-cancellation-and-deadline.md) | Preserve plugin settlement during cancellation and bound deadlines |
| [TC-026](test-cases/TC-026-plugin-resource-bounds-and-cleanup.md) | Bound plugin stderr and preserve cleanup |
| [TC-027](test-cases/TC-027-clean-cache-plugin-host-gate.md) | Run plugin-host tests and dependency checks from a clean cache |
| [TC-028](test-cases/TC-028-cli-package-boundary.md) | Keep the CLI package separate from the driver and compose cache and host |
| [TC-029](test-cases/TC-029-admitted-monitor-program-preparation.md) | Prepare and execute actual admitted monitor programs (planned until IR-721 lands) |

## 5. Verification and Delivery Boundary

[TM-001](tests.md) integrates FR-001 through FR-025, and TC-001 through
TC-039.
It distinguishes existing orchestration tests from planned driver tests and
records their verification owners. Cross-backend and CLI/library conformance
formerly described by CG FR-005 and IR-337 feed IR-528's G5b gate exclusively
in `filament-integration`; CG retains its local generation and atomic publication
obligations. TC-017 is a FSL-owned cross-repository binding test in that suite
and awaits FSL AR2 / QSL-514.

This reconciliation integrates the merged SP-D1–D9 specifications from driver
PRs #15 and #17. TC-018 was added in PR #18 to verify the binary boundary for
FR-002. IR-616 specifies caller-owned library cancellation and the
post-handoff source-provision lifetime; `fsl analyze` and `fsl monitor`
cancel it on SIGINT and SIGTERM (FR-022, FR-025), and analyze also on the
request's `deadline_ms`. IR-606 adapted the orchestrator to current upstream lifecycle APIs.
IR-607 through IR-610 deliver the remaining CLI, options, providers, cache,
AOT and proof execution chain. IR-609 separates driver/cache integration
(FR-007, TC-014) from the downstream cache implementation (FR-012,
TC-020..TC-022). Process-origin backend-kind projection now uses CG's
origin-aware descriptor conversion and the FSL registry origin; process-provider
dispatch and settlement remain gated on their routed-request and result APIs.
The `fsl-cli` adapter supplies plugin hello manifests to the FSL registry
builder, which admits them and assigns `Process` origin; the driver passes its
registry descriptors unchanged to CG negotiation. The driver does not
construct `BackendKind::Process`. The mapping checklist is: preserve manifest
domains and bounds in CG's process descriptor; handle `KindOutput::Process`
without an artifact; and use the plugin host plus typed FR-331 reader for
execution and terminal results. Same-identity descriptors with different
origins conflict and withdraw that identity. IR-351's shared specification work is absorbed
here, with no separate dependency revision ledger or policy artifact.

## References

- [FSL ADR-029](https://github.com/agent-ix/filament-spec-language/blob/main/spec/decisions/ADR-029-lifecycle-cli-provider-plugin-cache-codegen-boundaries.md), with ADR-011, ADR-012 and ADR-013.
- CG FR-005 CLI conformance and IR-337 parity scope; the one CLI is specified
  here, while CG retains codegen-specific atomic publication requirements.
- The `filament-integration` repository owns the gate evidence for this
  reconciliation.
- [Driver architecture](assurance/AD-001-driver-architecture.md).
- [Driver test matrix](tests.md).
