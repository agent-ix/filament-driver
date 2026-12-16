---
id: TC-012
title: "Register and invoke a first-party provider through Provider"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-005
    type: verifies
---
# TC-012: Register and invoke a first-party provider through Provider

## Description

Verify the linked Kani Provider slice: manifest admission and lookup, Kani
preflight refusals, CG-owned terminal mapping, and the generic result carrier
used by non-Kani providers. Full routed invocation and process-provider
terminal integration remain planned.

Scope: FR-005-AC-1 through FR-005-AC-11, FR-005-AC-16 through FR-005-AC-17,
and FR-005-AC-20 through FR-005-AC-23.
Planned Verus cases cover FR-005-AC-24 and FR-005-AC-25.

## Test Procedure

1. Register two providers with distinct identities and verify the FSL
   registry admits both and the driver resolves each identity to its provider.
2. Register identical linked manifests in both input orders. Verify FSL
   admits one descriptor and driver lookup does not select one implementation
   according to input order.
3. Exercise Kani item preflight with cancellation, backend mismatch, missing
   execution limits, and missing harness; verify each retains its typed
   failure.
4. Call the public `Provider::run` with a selected generated Kani item but no
   execution limits; verify it returns one typed missing-limits result.
5. Generate a Kani item with explicit `ProofCeilings`; verify the harness
   identity carries those exact memory and wall-clock values. Verify a typed
   `ProviderItemResult` retains CG's execution ceilings, memory observation
   and symbolic-argument bounds. Supply a different memory or wall-clock
   ceiling and verify a typed mismatch refusal occurs before CG execution.
6. Exercise Kani request construction with an explicitly supplied absolute
   launcher home directory and verify the same path reaches CG's execution
   request. Repeat with the home directory unknown while a child test process
   has a decoy `HOME`; verify the CG request receives `None`, not the
   environment value or a path inferred from another directory. The focused
   assertion is `src/provider.rs::kani_request_forwards_only_the_explicit_home_directory`.
7. Pass CG evidence with a `NoVerdict` diagnostic record through the typed
   Kani result carrier and verify its structured fields are unchanged. Repeat
   with diagnostics absent and verify they remain absent. Verify the driver
   does not parse diagnostic text or create a `KaniFailureCause`; see
   `src/provider.rs::provider_result_preserves_optional_cg_diagnostics_and_failure_cause`.
8. Construct generic provider results with non-Kani success and failure types.
   Verify each retains its request index and backend identity. Exercise the
   host adapter conversion with a non-Kani result carrier and verify its typed
   result reaches the caller unchanged.
9. Pass a cover-unsatisfied outcome and a timeout outcome through CG's
   `run_terminal_value`; verify they map to `Proved { success_checks: 0 }`
   and `Incomplete(TimedOut)` respectively.
10. The origin-aware FSL-to-CG descriptor projection is tested in
   `src/drive.rs`: build separate FSL registries with otherwise equal `kani`
   descriptors, one `Linked` and one `Process`, then verify their CG
   descriptor projections preserve identity, advertised pairs and the supplied
   origin. Then verify the driver's pre-negotiation conversion calls CG's
   `BackendKind::from_descriptor`: the same unknown identity is refused when
   Linked and becomes `Process(identity)` when Process. The driver does not
   construct that kind or infer it from identity. The Linked-origin half of
   FR-005-AC-1 is tested in `src/registry.rs`. Process-origin plugin hello
   registration through the `fsl-cli` process-provider adapter remains
   planned.

11. Verify the Kani output's terminal is the one produced by CG's
   `run_terminal_value` from the original evidence and optional replay
   settlement. Include `NoVerdict` with and without diagnostics and
   `FailedWithoutCounterexample` with absent and present causes. Confirm the
   driver forwards only CG's actual optional cause and diagnostics do not
   change the terminal. `src/provider.rs::cg_terminal_mapping_reads_original_failure_cause_not_diagnostics`
   checks cause forwarding and diagnostic neutrality, while
   `src/provider.rs::falsified_scalar_does_not_guess_a_replay_settlement`
   checks the optional replay settlement reaches CG's map.
12. Planned under QSL-655: keep a plugin counterexample in the shared carrier
    as a non-terminal candidate until FSL S6a replay reproduces it; do not emit
    `Refuted` before replay.
13. Build a linked provider registry from a manifest whose `wire` is absent.
    Verify `build_registry` retains canonical FR-331 bytes, includes present
    optional members and omits absent ones. Pass a retained manifest with
    `wire: None` directly to the FR-331 request adapter and verify it refuses
    rather than reconstructing the descriptor. Verify a supplied `wire` value
    is retained byte-for-byte, and an empty advertised-capability list is
    refused before the registry can emit a descriptor.
14. Submit a harness the driver generated on the general `rt::Integer` route
    (`x + 1` over `Int[0, 9]`) to the provider's production run path with a
    nonexistent launcher and crate. Verify the item's result is
    `KaniProviderFailure::NotTractable` carrying CG's
    `UnsupportedObligation::V2ClauseNotTractable` with the harness's node and
    operation identity, 4 bits, the general route and the shipped measured row;
    a launch attempt would have been an `Execution` refusal. Then generate the
    same source with CG's `generate_routed_native` (a genuine native-route
    harness) and verify it is not refused by that row: CG's execution refuses
    it as `HarnessNotInCrate` because the crate does not exist. Known gap: a
    `NotTractable` item has no terminal record, so `outcome_bytes` fails the
    whole batch as it does for an `Execution` refusal; CG ships no terminal map
    for `DecidedRunRefusal` and the driver adds none. FR-005-AC-22.

13. Build a registry from a linked manifest advertising
    `temporal-satisfaction` `bounded` with `fairness_kinds` of `[]`, and verify
    it registers; the same manifest with `fairness_kinds` of `None` is refused
    `invalid-fairness-kinds` cause `absent`. Build one with `["weak","strong"]`
    and verify the registered descriptor advertises exactly those kinds and the
    retained wire carries the list in order; with `None` the wire has no
    `fairness_kinds` member. FR-005-AC-23.

Test location: `src/registry.rs`, `src/drive.rs`, `src/provider.rs`,
`fsl-cli/src/backend_provider.rs`, `fsl-cli/src/process_provider.rs`, and
`tests/drive.rs`; full routed
invocation and process-provider terminal integration remain planned.

### Linked Verus dispatch

For FR-005-AC-24 and FR-005-AC-25, inspect the public build inventory and
the registry reported in the production prove outcome.
Select ConfigVersion's `VersionAdvances` and name `verus` in a native prove
source request and then in a request selecting the equivalent admitted
handoff. Supply relative `crate` and `toolchain` paths and invoke the CLI
from a different directory with a decoy verifier and compiler on `PATH`.
Observe the CG generation and verification calls. For the same claim,
compare the candidate sets with and without the Verus registration for an
unnamed prove item, with and without its Verus options, and for an
unnamed analyze item. Include a sibling naming another
backend. Independently remove the operation binding, remove the
`versionNumber` field mapping, bind the operation to a Rust function absent
from the selected library, and replace the selected storage field with
`i8` for the checked `Int[0,1000]` domain. Keep an independently valid
sibling and compare its settlement with its standalone result. Capture the
selected item's refusal stage, code, cause and locus at the Driver
boundary and observe generation and verification calls. Omit
`crate` and then `toolchain` from separate Verus selections. Send an unknown
option in another selection.

At CG FR-059's direct `generate_verus_operation_contract` boundary,
submit a `VerusEmissionKind::RustLoopInvariant` selection of the checked
`ParentOrder` occurrence with the explicit bound function
`store::Version::attempt_update`. Observe the typed generation refusal
before lookup or lowering. Verify that the Driver's native dispatch uses
`Postcondition` for `VersionAdvances`. The sibling postcondition control
continues through its normal generation and verification.

## Expected Results

- One linked Verus registration appears in the inventory, and its
  negotiation descriptor and callable engine participate only in
  `prove`. It advertises `operation-contract` in `unbounded` mode, omits
  `domains` and exposes the FR-833 option metadata. The unnamed prove
  and analyze cases preserve their existing candidate sets. Only
  the item naming `verus` can dispatch to it.
- Each admitted Verus item reaches CG with its own checked package,
  exact occurrence, item options, request-directory-resolved crate and
  toolchain, applicable limits, deadline and cancellation. The request
  echo retains the authored option strings. Each verification uses the
  selected toolchain and the generated artifact for that item. The decoy
  verifier and compiler are never invoked. The other backend's item is
  dispatched only to that backend.
- Missing operation and field mappings preserve the binding/generation
  refusal `missing_declaration`/`missing-name` with the missing effective
  element, its owning model and the referring checked locus. An unresolved
  authored function preserves the target resolution/generation refusal
  `invalid_model_binding`/`malformed-declaration` at the referring checked
  locus, with the authored binding and attempted Rust target as evidence.
  Inexact storage preserves the generation refusal
  `unsupported_projection`/`unsupported-requested-capability`, form
  `postcondition`, reason `inexact-integer-representation`, at the exact
  checked `versionNumber` field-read locus, with the field binding or Rust
  target as evidence.
- The direct loop selection returns a generation-stage
  `unsupported_projection`/`unsupported-requested-capability`, form
  `loop-invariant`, reason `rust-loop-addressing`, with the checked
  invariant occurrence as its locus and no artifact or verification.
- Each missing option is reported with
  `invalid_runtime_input`/`missing-member` at that option's pointer.
  The unknown option is reported with
  `invalid_capability`/`unknown-option` during option admission.
  The option defects reach no generation or verification. A generation-stage
  refusal reaches no verification. Each valid sibling retains its own
  standalone settlement.

- Distinct manifest identities become corresponding registered backends, and
  lookup resolves each uniquely registered linked provider.
- Repeating an identical linked manifest is FSL-idempotent. If multiple
  linked implementations share that identity, lookup does not choose one
  based on input order.
- Kani preflight preserves cancellation and backend mismatch and reports
  missing execution limits and harnesses as typed failures.
- The public `Provider::run` processes each selected item and returns its
  typed missing-limits refusal when execution is not configured.
- Caller-provided `ProofCeilings` appear unchanged in the generated harness
  identity; an execution request with differing ceilings is refused before
  execution. CG's evidence fields remain available through the typed provider
  result. CG FR-028 defines the wall-clock ceiling in the harness
  identity as the execution timeout; the driver supplies no second timeout.
- An explicitly supplied `KaniExecutionLimits.home_directory` reaches CG's
  request unchanged. An unknown home directory remains `None` even when a
  decoy process `HOME` is set. CG's optional diagnostics and failure cause
  remain unchanged in typed evidence; the driver reads neither diagnostic text
  nor ambient environment to choose a failure cause or terminal.
- CG maps cover-unsatisfied to `Proved { success_checks: 0 }` and timeout to
  `Incomplete(TimedOut)`; the driver does not reimplement that mapping.
- A general-route scalar harness is refused with CG's typed measured row
  before any Kani process starts; a native-route harness is not refused by it.
- Kani execution limits and terminal mapping remain Kani-specific. The shared
  result carrier preserves generic non-Kani success and failure data, request
  indexes and backend identities. Plugin `proved` results remain unmapped
  pending QSL-490 and QSL-655; the driver does not fabricate Kani
  `success_checks`. Plugin claims of replay-only causes remain tool failures.
  Cancellation is checked between routed items. The current CG execution API
  accepts no cancellation handle, so an already-running harness continues
  until its identity's `wall_clock` ceiling.
- Process-origin plugin admission remains planned with plugin-host work. The
  test covers projection of the supplied origin into CG's descriptor and CG's
  `BackendKind::from_descriptor` classifies the descriptor from that origin.
  The driver does not construct CG process kinds from provider manifest bytes.
- Linked registry admission retains canonical FR-331 bytes. Present optional
  members survive and absent members remain absent; the FR-331 request adapter
  refuses `wire: None` rather than reconstructing a manifest.
