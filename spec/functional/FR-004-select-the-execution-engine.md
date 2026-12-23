---
id: FR-004
title: "Select the execution engine without substitution"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-spec-language/ADR-029
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-296
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-279
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-089
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-090
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-306
    type: depends_on
  - target: ix://agent-ix/filament-driver/FR-002
    type: depends_on
---
# FR-004: Select the execution engine without substitution

## Description

For an execution request, the driver SHALL select the engine named by
`--engine interpreter|aot|jit`; when the option is absent, it SHALL select
`interpreter`. The driver SHALL run only the selected engine. It SHALL refuse
before any lifecycle stage when the selected engine is not linked into the
binary, and SHALL NOT substitute another engine.

The CLI uses FSL's command entry for interpreter and JIT execution. AOT is
unavailable. The separate Rust library entry `filament_driver::execute`
supplies the interpreter alone and refuses AOT and JIT before compilation.

The public library execution request SHALL carry a caller-owned FSL
`ObjectEnvironment`. The selected interpreter SHALL pass that same environment
unchanged to FSL `spine::run_with_exec`, together with the request-owned `Exec`. The driver SHALL return FSL's actual typed
execution outcome unchanged when evaluation uses the supplied environment.
FSL outcomes for absent context depend on the operation: an absent lookup may
produce `Undefined` under FSL FR-090, while an unresolved population identity
produces FSL's typed refusal under FR-089. The driver SHALL NOT supply a
missing value for the public library request or derive context from display
text or package bytes. The CLI delegates any `call.snapshot` in the run
document to FSL's existing snapshot admission.

## Inputs

- An execution request and optional `--engine` value.
- The caller-owned typed FSL `ObjectEnvironment` for a public library request.
- A CLI run document and any caller-supplied limits or provider configuration.
- The execution engines linked into the binary.

## Outputs

- The selected engine's typed execution outcome, or a pre-stage refusal.
- FSL's unchanged typed execution outcome, including its defined `Undefined`
  and typed-refusal cases.

## Behavior

- If a caller supplies a value outside `interpreter`, `aot` and `jit`, then
  the CLI SHALL reject it as an unknown argument with FSL's refusal category.
- If a caller selects a recognized engine not linked into the binary, then
  the CLI SHALL refuse before any stage as unsupported, naming the engine.
- The driver SHALL invoke only the selected engine, including after a
  preparation failure or unsupported result.
- When a test injects an engine-invocation callback into the private selection
  and dispatch function called by public `execute`, the test SHALL observe the
  exact typed failure returned by that function. A separate selector, a
  constructed `ExecutionFailure`, or a helper that does not traverse this
  shared dispatch function SHALL NOT count as evidence for AC-4. A callback
  invocation count alone SHALL NOT establish no substitution unless the test
  boundary observes every reachable engine invocation.
- When the public `execute` function runs in production, the driver SHALL
  supply FSL `spine::run_with_exec` as the engine-invocation callback.
- The driver SHALL keep the engine-invocation callback private.
- The driver public API, CLI, configuration, environment, and production
  defaults SHALL NOT expose selection of an injected callback.
- The driver execution boundary SHALL require the caller-owned
  `ObjectEnvironment`; it SHALL pass the same value unchanged to FSL
  `spine::run_with_exec` for the selected interpreter.
- The CLI SHALL pass the request to FSL without supplying a separate object
  environment. FSL starts with an empty environment and admits snapshot
  bindings from the call.
- The CLI SHALL resolve one execution selection through FSL before reading
  provider configuration, clocks or dependent inputs. FSL checks supply
  before reading the request. For JIT, FSL admits only a source function call
  before provider startup. The CLI SHALL use that selection unchanged on
  plain and provider-enabled runs, including calls carrying requirements.
- The CLI SHALL accept `prepare.code_bytes` for JIT calls and pass its value
  to FSL. An interpreter selection refuses this setting.
- When Linux or macOS delivers SIGINT or SIGTERM during function execution,
  the CLI SHALL cancel the request owner once, preserve the first cancellation
  cause, finish provider cleanup and report FSL's outcome once.
- The driver SHALL preserve FSL's actual typed outcome when an object lookup
  is absent, including FSL's `Undefined` outcome where FR-090 specifies it.
- If a population argument names an identity with no binding in the supplied
  environment, the driver SHALL return FSL's existing typed refusal unchanged,
  as specified by FR-089-AC-4.
- A public library request SHALL NOT default its required environment.
- The driver SHALL NOT infer object context from display text or package
  bytes.
- The driver SHALL NOT replace FSL's typed refusal with a different outcome.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-004-AC-1 | An execution request without `--engine` runs the interpreter and returns its result. | Test (TC-011) |
| FR-004-AC-2 | A value outside the closed engine set is refused before any stage with FSL's refusal category and names the supplied value. | Test (TC-011) |
| FR-004-AC-3 | A recognized engine absent from the binary is refused before any stage with category unsupported; no other engine runs, and process status equals FSL's category exit function. | Test (TC-011) |
| FR-004-AC-4 | When the selected engine returns unsupported or a typed preparation failure, that result is returned and no other engine is invoked. | Test (TC-011) |
| FR-004-AC-5 | The public execution request carries the caller-owned typed FSL `ObjectEnvironment`, and the selected interpreter passes that same value unchanged to FSL `spine::run_with_exec` together with the request-owned `Exec`. | Test |
| FR-004-AC-6 | Given a function whose result depends on object context, a nonempty caller environment produces the FSL result for that context and differs from the result with an empty environment; the public library request derives no context or default. | Test |
| FR-004-AC-7 | Given a FSL-defined absent object lookup whose FSL result is `Undefined`, the driver returns that `Undefined` outcome unchanged and does not replace it with a refusal or another outcome. | Test |
| FR-004-AC-8 | Given a population argument whose identity has no binding in the caller-supplied environment, the driver returns FSL's existing typed refusal unchanged, as required by FSL FR-089-AC-4. | Test |
| FR-004-AC-9 | The CLI supplies no separate object environment. FSL owns the initially empty environment and any snapshot admission. Public library callers still supply their required environment. | Inspection (TC-011) |
| FR-004-AC-10 | The engine-invocation callback is private to the driver implementation; public `execute` supplies FSL `spine::run_with_exec`, and the public API, CLI, configuration, environment, and production default expose no callback selector. | Inspection |
| FR-004-AC-11 | On ordinary and provider-enabled runs, a supported JIT source call gives the same semantic outcome bytes as the interpreter. An unsupported entry returns `untranslatable-entry` (21) even when the interpreter can complete it. AOT refuses before opening any input. A linked JIT non-call refuses before provider startup. Both return `backend-not-supplied` (21). | Test (TC-011) |
| FR-004-AC-12 | On both run paths, exhausting the JIT preparation size limit reports FSL's typed bounded stop as `stage_limit_exceeded` (22), with its setting and bound. Raising that limit permits the call. Interpreter calls refuse the setting (20). | Test (TC-011) |
| FR-004-AC-13 | During interpreter or JIT execution on either run path, SIGTERM gives one incomplete outcome (22) with `cancelled/requested`, null last stage and no result. A prior deadline retains `cancelled/deadline`. During settlement, SIGINT or SIGTERM preserves the completed function result, marks an open requirement incomplete with `cancelled/requested` and exits 22 after provider cleanup. | Test (TC-011, TC-028) |

## Dependencies

- FSL ADR-029 EB-8 and FR-296; FSpec FR-306.
- FSL `fsl-semantics::model::object_environment::ObjectEnvironment` is the
  typed evaluation context. FSL owns its contents and semantics; the driver
  carries the caller's value to the run boundary.
- FSL FR-089-AC-4 defines typed refusal for an unresolved population identity;
  FSL FR-090 defines `Undefined` for the absent-lookup mode that requests it.
- Full no-substitution evidence for AC-4 requires a second production engine
  or an upstream-supported shared dispatch contract that represents a
  selected engine's typed `Unsupported` result and makes every reachable
  engine invocation observable through one test boundary. The current private
  callback can return FSL `RunRefusal::UnsupportedResult` with category
  `Unsupported`, as well as typed preparation refusals. This is distinct from
  the driver's pre-invocation `ExecutionFailure::UnsupportedEngine` for an
  engine not linked into the binary. A callback-only count cannot observe a
  direct invocation outside that callback. Completion evidence for AC-4 is
  deferred to IR-1435, which is blocked by IR-610.
- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md) defines the
  command entry point and exit function.
- [TC-011](../test-cases/TC-011-execution-engine-selection.md).
