---
id: TC-011
title: "Select only the requested execution engine"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-004
    type: verifies
---
# TC-011: Select only the requested execution engine

## Description

Verify the `--engine` default, closed set, unavailable-engine refusal and
no-substitution behavior. Also verify that the selected interpreter receives
the caller-owned `ObjectEnvironment` unchanged for public library requests,
preserves FSL's actual outcome when object context is absent, including both
FSL-defined `Undefined` and typed-refusal cases. Verify the CLI's linked JIT
selection on both the plain and provider-enabled run paths.

This case covers FR-004-AC-1 through FR-004-AC-15.

## Test Procedure

1. Run an execution request without `--engine` and observe which backend runs.
2. Run with an unknown engine name.
3. Run with a recognized engine that is not linked into the binary.
4. Run the linked interpreter with a source-byte bound that causes a typed
   preparation refusal. Compare the driver's exact typed refusal with a direct
   `fsl_replay_spine::spine::run_with_exec` using the same source, call and limits.
5. Exercise the current private callback through the same selection and
   dispatch function called by public `execute` with two designated failures:
   FSL `RunRefusal::UnsupportedResult` and a typed preparation refusal. For
   each case, assert the exact refusal and FSL document are returned and the
   callback ran exactly once. This callback count alone SHALL NOT be reported
   as proof of no substitution.
6. Inspect `src/execute.rs`: confirm the callback type returns only FSL run
   success or `RunRefusal`, including `RunRefusal::UnsupportedResult` whose
   category is `Unsupported`. Distinguish this selected-engine result from
   `ExecutionFailure::UnsupportedEngine`, which is produced before callback
   invocation when an engine is not linked into the binary.
7. Full AC-4 verification remains blocked until a second production engine
   or upstream-supported shared dispatch contract makes every reachable
   engine invocation observable through the same test boundary. At that
   boundary, inject `RunRefusal::UnsupportedResult` and a typed preparation
   failure from the selected engine; assert exact result preservation, one
   selected-engine invocation, and zero invocations of every alternative
   engine. An added direct engine call outside the counted boundary SHALL make
   this test fail; if the seam cannot enforce that property, AC-4 remains
   Partial.
8. Inspect `src/execute.rs` and `fsl-cli/src/cli.rs`: confirm public
   `execute` calls the same private dispatch function with FSL
   `spine::run_with_exec`, and neither the public API nor CLI, configuration, or
   environment can select the test callback.
9. Inspect `fsl-cli/src/cli/commands.rs` and confirm the CLI passes the
   run document to FSL with no separate object environment. Confirm the
   interpreter-only Rust library request still requires its own environment.
10. Through the public library execution request, run a function whose result
   depends on an object supplied in a nonempty caller-owned
   `ObjectEnvironment`; run the same call with an empty environment and
   compare both driver outcomes with direct FSL runs using those exact
   environments.
11. Run a function with a population argument whose identity has no binding in
   the caller-supplied environment; compare the driver's typed refusal with
   direct FSL, as specified by FSL FR-089-AC-4.
12. Run a `lookup<T>(p, r) absent undefined` query whose bound population has
   no matching key; compare the driver's `Undefined` outcome with direct FSL,
   as specified by FSL FR-090.
13. On ordinary and provider-enabled runs, compare a supported JIT call's
    output bytes with the interpreter's. Run a JIT-unsupported entry that the
    interpreter can evaluate. Check an unlinked AOT selection against missing
    inputs and a linked JIT non-call against a provider startup marker.
14. On each JIT path, lower `prepare.code_bytes` and retry with the bound
    raised. Repeat the override with the interpreter and verify it is refused.
15. Send SIGINT and SIGTERM in separate runs while a process provider is
    settling an open requirement after the function completed (TC-028).
16. In a linked AOT build, select an explicit relative toolchain descriptor
    containing paths relative to its directory and pass both preparation
    limits. Record the resolved toolchain and limits at the FSL boundary.
    Repeat with a missing or duplicate option, an unreadable descriptor,
    unknown and duplicate members, and an interpreter or JIT selection.
    Use sentinels for request reads and provider startup. Run the named
    option in an unlinked build with an unreadable descriptor. Also run the
    unlinked build with well-formed positive overrides for both preparation
    settings and missing run inputs, with and without provider configuration.
    In a linked build, select a well-formed descriptor with an incompatible
    target.
17. In linked AOT, measure a supported entry's actual translated-node and
    retained-code requirements with the real generator, build and run path.
    With the other bound sufficient, run once with the translated-node bound
    one unit below its requirement and once with the code-byte bound one byte
    below its requirement. Observe every reachable engine invocation. For
    each failure raise only the reached limit to the reported needed value
    and repeat.

The tests live in `src/execute.rs` and `fsl-cli/tests/binary_process.rs`,
including the `common/jit_execution.rs` and `common/jit_signals.rs` modules.

## Expected Results

- The omitted option selects the interpreter.
- JIT success preserves the interpreter's semantic outcome bytes. An
  unsupported entry gives `untranslatable-entry` (21). Unlinked AOT and the non-call
  give `backend-not-supplied` (21) without starting providers.
- The linked AOT case passes the correctly resolved toolchain and the exact
  preparation limits. Invalid command options and descriptors give exit 20
  without reading the run input or starting a provider. Unlinked AOT gives
  exit 21 without reading the descriptor. A host-incompatible target yields
  the typed preparation failure and runs no alternate engine.
- Well-formed preparation overrides preserve unlinked AOT's exit 21
  `backend-not-supplied` before any stage or provider startup.
- Each linked AOT preparation exhaustion gives exit 22
  `stage_limit_exceeded` with its own exact setting, bound and needed
  value. Neither failure invokes an alternate engine. Each funded repeat
  produces the expected evaluation.
- Each exhausted JIT preparation bound gives `stage_limit_exceeded` (22)
  with its own setting, bound and attempted count. Funding it permits the
  call. The interpreter refuses each setting (20).
- SIGTERM produces one incomplete document (22) with `cancelled/requested`,
  null last stage and no result. An earlier deadline gives `cancelled/deadline`.
  Providers finish cleanup before the process exits.
- A signal during settlement preserves the completed function result. The
  open requirement is incomplete with `cancelled/requested` and the command
  exits 22 after cleanup.
- An unknown name is refused before any stage with FSL's refusal category.
- A recognized but unavailable engine is refused before any stage with exit
  status selected by FSL's category exit function and category unsupported.
- The CLI passes the run document without a separate object environment.
  FSL initializes the empty environment and admits any snapshot bindings.
  The Rust library caller supplies its own required `ObjectEnvironment`.
- Callback-injected tests can verify exact FSL failure preservation through
  the current shared dispatch function for both `RunRefusal::UnsupportedResult`
  and a typed preparation refusal. Their callback counts do not establish
  that an alternate engine was never invoked.
- Full no-substitution verification remains Partial until a second production
  engine or upstream-supported shared dispatch boundary can represent the
  selected-engine result and make all engine invocations observable; the
  oracle checks exact failure, one selected invocation, and zero alternative
  invocations, and fails if any invocation bypasses it.
- Inspection confirms the callback is private, public `execute` supplies FSL
  `spine::run_with_exec`, and no API/CLI/configuration/environment/default surface
  selects a callback.
- The nonempty caller environment reaches FSL unchanged: the driver's result
  matches the direct FSL result for that environment and differs from the
  direct FSL result using an empty environment.
- When a population argument names an identity absent from the environment,
  the driver returns the same typed FSL refusal as the direct run.
- When an `absent undefined` lookup has no matching key, the driver returns
  FSL's `Undefined` outcome unchanged. The driver does not replace FSL's
  operation-specific outcome with a refusal or another outcome.
- The driver does not create a default environment or derive context from
  display text or package bytes.
