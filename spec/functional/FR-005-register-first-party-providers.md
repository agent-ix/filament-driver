---
id: FR-005
title: "Register first-party providers through one typed interface"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-spec-language/ADR-029
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-288
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-075
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-331
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-069
    type: depends_on
  - target: ix://agent-ix/filament-contract-codegen/FR-017
    type: depends_on
  - target: ix://agent-ix/filament-contract-codegen/FR-029
    type: depends_on
  - target: ix://agent-ix/filament-driver/FR-002
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-350
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-349
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-290
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-353
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-483
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-833
    type: depends_on
  - target: ix://agent-ix/filament-contract-codegen/FR-059
    type: depends_on
---
# FR-005: Register first-party providers through one typed interface

## Description

For the library's generated-request path, the driver SHALL expose one
`Provider` trait for its first-party providers. The trait SHALL expose the
provider's FR-331 manifest and run the routed request with the emitted package, provider limits
and cancellation handle, returning typed provider results. The driver SHALL
register each linked provider through its manifest and pass the resulting
registry to the lifecycle operation that uses it. Process-provider registration
is specified in Behavior. The linked Verus provider uses FSL's typed
`prove` provider boundary.

## Inputs

- A first-party provider implementation.
- Its FR-331 `ProviderManifest`.
- The emitted package, routed `ProviderRequest`, `ProviderLimits` and
  `Cancel` supplied for one run.
- For Kani generation, an explicit CG `ProofCeilings` value carrying the
  memory-byte and wall-clock ceilings that become part of each harness
  identity.
- For Kani execution, `KaniExecutionLimits.home_directory`, an optional
  absolute launcher home-directory path supplied by the caller when that
  launch context is known.

## Outputs

- The provider manifest for registration.
- Typed `ProviderResults` for the routed request.

## Behavior

- The trait SHALL provide `manifest(&self) -> ProviderManifest` and
  `run(&self, package: &EmittedPackage, request: &ProviderRequest, limits:
  &ProviderLimits, cancel: &Cancel) -> ProviderResults`.
- The driver SHALL register the manifest using the same manifest conversion
  used to build the backend registry.
- The driver SHALL derive backend identity from the manifest identity.
- The driver SHALL pass the request's emitted package, routed items, limits
  and cancellation handle to the selected provider without altering them.
- The driver SHALL preserve each provider result's request index and backend
  identity in the shared result carrier.
- For Kani results, the driver SHALL use CG's `run_terminal_value` mapping
  (FR-009-AC-4); Kani evidence SHALL NOT be used to define a second terminal
  mapping in the driver.
- When FSL replay has not settled a plugin counterexample, the driver SHALL
  retain it as a non-terminal candidate and SHALL NOT emit `Refuted` for it.
  FSL replay must reproduce the candidate before the driver emits `Refuted`
  (ADR-029 PV-2 item 4).
- The driver's shared `ProviderResults` SHALL represent provider results and
  failures without requiring Kani-specific evidence or failure types. For a
  Kani result, the driver SHALL use CG's authoritative `run_terminal_value`
  mapping (FR-009-AC-4); for a process-provider result, FSL owns terminal
  values and their categories. The driver SHALL preserve typed FR-331 result
  fields and FR-272 diagnostic fields without parsing free-form diagnostic
  text to choose a FSL terminal. It SHALL NOT define a parallel terminal
  vocabulary or remap a FSL terminal from text.
- The driver SHALL preserve a provider failure's typed FR-272 `Diagnostic`,
  including fields represented by FSL's `OutcomeDiagnostic`, separate from
  the FSL terminal value. It SHALL NOT inspect free-form diagnostic text or
  detail to choose a terminal; a terminal mapping must be defined by FSL.
- When FSL has not provided its trusted proof-basis terminal for a plugin
  `proved` result, the driver SHALL retain the result as unmapped data and omit
  fabricated Kani `success_checks`.
- Per ADR-029 PL-7, the driver SHALL reject plugin claims of `replay-parity`,
  `replay-refused`, or `kani_vacuous_proof` as failed results. The FSL reader's
  `invalid_result`/`unknown-cause` diagnostic SHALL remain separate from the
  terminal; the driver SHALL NOT invent a transport-failure cause.
- When a caller requests Kani generation, the caller SHALL supply CG
  `ProofCeilings` containing explicit memory-byte and wall-clock bounds.
- The driver SHALL pass the caller's `ProofCeilings` unchanged to
  `KaniGenerationContext`.
- When Kani execution begins, the provider SHALL require the caller's
  `ProofCeilings` to equal those embedded in the generated harness identity.
  A mismatch SHALL remain a typed refusal.
- CG execution SHALL use the embedded identity ceilings and retain its
  observed ceilings, memory observation and symbolic-argument bounds in the
  typed execution evidence. CG FR-028 defines the wall-clock ceiling as the
  execution timeout; the driver SHALL NOT supply a second timeout.
- When Kani execution is requested, the driver SHALL set CG's
  `KaniExecutionRequest.home_directory` to the optional absolute launcher home
  directory supplied by `KaniExecutionLimits.home_directory`, including
  `None` when the caller does not know it. The driver SHALL NOT read ambient
  process environment variables or infer a home directory from the
  installation, crate directory, or target directory.
- The driver SHALL retain CG's `KaniExecutionEvidence` unchanged in its typed
  Kani result, including its optional `diagnostics` and `failure_cause` fields;
  absence of either field SHALL remain absence.
- For each plugin hello, the `fsl-cli` host hello admitter SHALL call the FSL
  descriptor-admission boundary once with caller-supplied origin `Process` and
  return the admitted descriptor plus its FR-331 DTO to the driver.
- The driver SHALL register each admitted descriptor in its single FSL
  registry without re-admission; `fsl-cli` SHALL NOT build another registry.
- The driver-owned `AdmittedRegistry` SHALL retain one lossless
  `ProviderManifest` carrier for each registered candidate.
- The `fsl-cli` adapter SHALL convert each process hello DTO losslessly into
  the retained `ProviderManifest` carrier at admission.
- When building the registry for a linked provider, the driver SHALL populate
  its `ProviderManifest` carrier from that provider's FR-331 manifest. Optional
  members absent from that manifest SHALL remain absent rather than being
  synthesized.
- The driver SHALL preserve FSL's typed duplicate-backend refusal and
  withdrawn-identity outcome; it SHALL NOT implement duplicate policy itself.
  Per FSpec FR-290-AC-9, equal descriptors are idempotent; per
  FR-290-AC-10, an unequal descriptor for an existing
  `BackendId` withdraws that identity (FSL FR-075-AC-4/AC-7 and QSL-637).
- The driver SHALL preserve a caller-supplied `Process` origin, descriptor
  identity and advertised pairs when registering a process descriptor and
  projecting it to CG unchanged. When preparing descriptors for negotiation,
  the driver SHALL call
  CG's `BackendKind::from_descriptor`, which constructs
  `BackendKind::Process` from the supplied origin. The driver SHALL NOT
  construct the kind or map backend identity to it.
- When a plugin hello manifest contains invalid domains, the `fsl-cli` host
  hello admitter SHALL pass the domain labels to FSL descriptor admission and
  preserve QSL-654's typed
  per-registration `invalid_capability` refusal with cause `invalid-domains`.
  The driver SHALL NOT validate domains or construct this refusal itself.
- When a plugin hello manifest has an absent or unknown kind or mode, the
  driver SHALL preserve FSL's typed per-registration `invalid_capability`
  refusal.

### Linked Verus provider

- The driver SHALL declare the `verus` backend once in `linked_set()` with
  origin `Linked` and the single advertised pair `operation-contract` and
  `unbounded` of FSpec FR-350. Its descriptor omits `domains`. Its
  `options` entries `crate` and `toolchain` carry the empty-string
  metadata specified by FSpec FR-833. Required option admission reads
  the original item options, so these entries supply neither selection.
  When composing `prove`, the driver SHALL include that same registration
  in the negotiation descriptors and the callable FSL provider engines.
  In the first release, the driver SHALL apply FSpec FR-290's Verus
  candidate rule before default backend narrowing. Only a `prove` item
  with explicit `backend: "verus"` may have Verus in its candidate set.
  Providing `crate` or `toolchain` alone leaves the item's backend
  selection unchanged. The Verus registration SHALL be absent from
  other operations' routing. Its inventory projection follows
  [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md).
- When FSL dispatches a selected Verus item from a source request or an
  admitted handoff request, the driver adapter SHALL forward the selected
  checked package and FR-483 operation-contract claim occurrence and extent,
  request index and backend,
  admitted item options and resolved `crate` and `toolchain` selections,
  applicable limits, provider deadline and cancellation handle to the CG
  Verus path. FSL resolves both paths once against the native request
  directory under FSpec FR-833. The request echo retains the authored option
  strings. The driver SHALL use the admitted toolchain selection for all
  verifier and compiler work. The driver SHALL pass the selected postcondition
  occurrence, checked FR-353 binding projection and admitted target context
  to CG FR-059 generation. When generation succeeds, the driver SHALL pass
  that item's exact `VerusArtifact` and admitted toolchain to CG FR-059
  execution. An item refused before generation SHALL invoke neither
  generation nor verification. If generation refuses, the adapter SHALL
  preserve that refusal and SHALL NOT invoke verification.
- The first Verus release covers the bound ConfigVersion postcondition
  `VersionAdvances` at `store::Version::attempt_update`. The routed adapter
  SHALL supply CG's `Postcondition` emission kind and preserve typed
  binding, target resolution and representation refusals with their loci.
  CG FR-059's direct typed generation entry owns the excluded
  `RustLoopInvariant` selection and its generation-stage refusal.
  The first release SHALL execute the native route without proof caching.
- The adapter SHALL pass FSL's run controls to CG without resetting the
  deadline or cancellation. The driver SHALL return CG's typed disposition,
  `VerusExecutionEvidence` or failure to the FSL owner, preserving the item
  association and any source locus. The terminal outcome follows
  [FR-009](FR-009-settle-execute-and-replay-results.md).
- Implementation requires FSL to route the authored operation-contract
  claim to the selected linked provider for both source and admitted
  package requests, with the same admitted option context and FR-331
  settlement in both paths.

### Linked SMT provider

- When `analyze` receives an admitted FR-561 `linked_smt` selection, the
  driver SHALL include the same single `Linked` first-party `smt`
  registration in its negotiation descriptors and FSL provider engines.
  It SHALL retain the Codegen adapter's FR-331 descriptor with its exact
  advertisements, declared `obligation_forms` and linked tool identity.
  The configured executable paths select cvc5 and its optional Z3
  cross-check inside that provider. Registry selection remains unchanged
  when `linked_smt` is absent.
- The driver SHALL use the normal `analyze` entry with the existing
  checked request, provider limits and cancellation handle. FSL owns
  item admission and settlement under FR-349. Codegen owns solver
  probing and execution. The driver SHALL preserve the typed outcome
  for the selected item and the settlements for other items.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-005-AC-1 | A compile-time provider implementing `Provider` returns its FR-331 manifest; the descriptor-construction caller supplies origin `Linked`, and FSL registry registration preserves that origin and the manifest identity. | Test (TC-012; `src/registry.rs` asserts the Linked origin; Process origin registration and projection are partially covered by FR-005-AC-5) |
| FR-005-AC-2 | The provider receives the same emitted package, routed request, limits and cancellation handle supplied by the driver, and its typed results are returned without semantic changes. Kani generation uses caller-supplied `ProofCeilings`; execution requires those ceilings to match the harness identity and preserves CG's ceiling, memory and symbolic-argument evidence. | Test (TC-012) |
| FR-005-AC-3 | Two providers with distinct manifest identities are registered as distinct backends; a run invokes only the provider selected for its routed items. | Test (TC-012) |
| FR-005-AC-4 | The driver preserves FSL registry results: an equal descriptor repeat is idempotent; an unequal descriptor for an existing `BackendId`, including one with a different origin, returns the typed duplicate-backend refusal, withdraws that identity, and invokes neither provider. | Partial (TC-012 checks equal linked-manifest idempotence; process-origin registration remains with plugin-host work) |
| FR-005-AC-5 | The driver preserves a caller-supplied `Process` origin, descriptor identity and advertised pairs when it registers the descriptor and projects it to CG unchanged. | Partial (TC-012 covers caller-admitted registration and projection; plugin hello admission remains planned in TC-013) |
| FR-005-AC-6 | The driver's shared provider-result carrier preserves each routed item's request index and backend identity. | Partial (TC-012, TC-013; `src/provider.rs::shared_provider_carrier_preserves_non_kani_data_and_failures` verifies generic typed successes and failures; the host adapter preserves a non-Kani carrier; end-to-end routed process invocation remains planned under IR-629) |
| FR-005-AC-7 | A plugin counterexample received before FSL replay is represented in the shared result carrier as a non-terminal candidate; it has no `Refuted` terminal until FSL S6a replay reproduces it. | Test (TC-013; `frontend_cli` tests reproduced, readable-but-false and unusable assignment candidates through native process execution and replay) |
| FR-005-AC-8 | For Kani results, the driver passes CG's `KaniExecutionEvidence` and the optional replay settlement to CG's authoritative `run_terminal_value`; the driver implements no second mapping, and neither evidence diagnostics nor their text define or alter the terminal category. | Partial (TC-012 exercises CG's mapping; the driver does not implement a second mapping) |
| FR-005-AC-9 | The driver represents non-Kani provider data without Kani-specific evidence or failure types, while FSL remains the owner of terminal values and categories. | Partial (TC-012, TC-013; generic typed result/failure carriers are verified; plugin terminal mapping remains planned under QSL-490 and QSL-655) |
| FR-005-AC-10 | The driver does not map plugin `proved` results to a terminal until FSL supports its trusted proof basis, and it does not fabricate Kani `success_checks`. | Test (TC-013; `analyze_provider_config_settles_an_item_on_the_process_provider` asserts FSL's trusted inductive basis and absence of Kani checks) |
| FR-005-AC-11 | Per ADR-029 PL-7, the driver rejects plugin claims of `replay-parity`, `replay-refused`, or `kani_vacuous_proof` as failed results and carries FSL's `invalid_result`/`unknown-cause` diagnostic separately, without inventing a transport-failure cause. | Test (TC-013; `plugin_replay_and_vacuity_claims_are_tool_failures`) |
| FR-005-AC-12 | For each plugin hello, the `fsl-cli` host hello admitter calls FSL descriptor admission once with caller-supplied origin `Process` and returns the admitted descriptor to the driver. | Test (TC-013; `fr331_hello_is_admitted_once_and_retained_for_registry_snapshot`) |
| FR-005-AC-13 | The driver registers each admitted descriptor in its single FSL registry without re-admission, and `fsl-cli` builds no second registry. | Test (TC-013; `fr331_hello_is_admitted_once_and_retained_for_registry_snapshot` registers the admitted descriptor in the existing registry) |
| FR-005-AC-14 | The driver-owned `AdmittedRegistry` retains one lossless `ProviderManifest` carrier for each registered candidate. | Test (TC-013; mixed linked/process registry, linked optional-member/caller-wire preservation and real process hello snapshot controls) |
| FR-005-AC-15 | The `fsl-cli` adapter converts each process hello DTO losslessly into the retained `ProviderManifest` carrier at admission. | Test (TC-013; full hello-admission and real-process snapshot controls preserve optional members and canonical wire bytes) |
| FR-005-AC-16 | When building the registry for a linked provider, the driver populates its `ProviderManifest` carrier from that provider's FR-331 manifest; optional members absent from the manifest remain absent. | Test (TC-012; `src/registry.rs` verifies canonical bytes, optional-member absence, caller-supplied wire preservation, and refusal of empty advertisements; `fsl-cli/src/backend_provider.rs::request_stage_refuses_missing_manifest_wire_without_reconstruction` verifies the adapter refuses a missing wire descriptor) |
| FR-005-AC-17 | Before negotiation, the driver projects each FSL registry descriptor through CG's `BackendKind::from_descriptor` and CG constructs `BackendKind::Process` from the supplied `Process` origin; the driver does not construct the kind or map backend identity to it. | Test (TC-012; `src/drive.rs::backend_kind_conversion_uses_admitted_origin` verifies equal identities classify by their FSL-admitted origin and an unknown Linked identity remains refused) |
| FR-005-AC-18 | When a plugin hello manifest contains invalid domains, the driver passes the labels to FSL descriptor admission and preserves QSL-654's per-registration `invalid_capability` refusal with cause `invalid-domains`; the driver does not validate domains or construct the refusal. | Test (TC-013; `invalid_domains_reach_fsl_admission_without_driver_reclassification`) |
| FR-005-AC-19 | When a plugin hello manifest has an absent or unknown kind or mode, the driver preserves FSL's typed per-registration `invalid_capability` refusal. | Test (TC-013; `absent_and_unknown_hello_labels_reach_fsl_admission`) |
| FR-005-AC-20 | The driver forwards `KaniExecutionLimits.home_directory` unchanged to CG's `KaniExecutionRequest`; if it is `None`, the driver passes `None` even when the process environment has a `HOME` value. The driver does not infer the path from other directories or from the selected Kani installation. | Test (`src/provider.rs::kani_request_forwards_only_the_explicit_home_directory`; TC-012) |
| FR-005-AC-21 | The typed Kani result retains CG's `KaniExecutionEvidence` unchanged: a `NoVerdict` diagnostic record and a present `failure_cause` remain equal to CG's values, while absent optional fields remain absent. The driver does not parse diagnostics or derive a failure cause from them. | Test (`src/provider.rs::provider_result_preserves_optional_cg_diagnostics_and_failure_cause`; TC-012) |
| FR-005-AC-22 | Before the linked Kani provider launches any item, it passes CG's shipped general-route scalar tractability table (`TractabilityTable::shipped_general_route_scalar()`) to CG's decided execution wrapper `execute_kani_obligation_decided`. A matching current `not_tractable` row is preserved as `KaniProviderFailure::NotTractable`, carrying the harness path and CG's `UnsupportedObligation::V2ClauseNotTractable` unchanged. If the decider returns Run but the table has a matching stale `not_tractable` row for the same route, operation and width, that harness is not launched: the item returns the distinct `KaniProviderFailure::StaleTractabilityEvidence` with CG's typed historical row and current generator/kernel versions. This stale-evidence check does not change `TractabilityTable::decide`; stale `tractable` and `verus_proved` rows do not refuse. A harness with no matching stale refusal proceeds to CG's own execution and its refusals. The driver does not reproduce the decision, edit measured rows or reclassify either refusal. | Test (`src/provider.rs::general_route_scalar_harness_is_refused_before_any_kani_launch`, stale-evidence provider test, `src/provider.rs::native_route_scalar_harness_still_reaches_execution`; TC-012; CG FR-056-AC-18) |
| FR-005-AC-23 | When a linked provider's FR-331 manifest carries a `fairness_kinds` list (`ProviderManifest.fairness_kinds` is `Some`, including the empty list), the driver passes that list, in manifest order and unchanged, to FSL descriptor admission as the `fairness_kinds` member (`FairnessKindsMember::List` of string labels), and writes it to the retained canonical linked wire; a manifest without the member (`None`) supplies no member, writes none, and keeps FSL's existing refusal for a `temporal-satisfaction` backend (`invalid-fairness-kinds`, cause `absent`). The `fsl-cli` process adapter fills the retained carrier from the hello's `fairness_kinds` member. The driver does not validate, default, reorder or deduplicate the labels; FSL owns every fairness-kinds refusal. | Test (TC-012; `src/registry.rs::linked_temporal_manifest_with_an_empty_fairness_list_registers`, `src/registry.rs::linked_temporal_manifest_without_fairness_kinds_keeps_the_absent_refusal`, `src/registry.rs::linked_manifest_carries_fairness_kinds_to_the_descriptor_and_wire`, `fsl-cli/src/backend_provider.rs::process_hello_fairness_kinds_fill_the_retained_carrier`; FSpec FR-331, FSL FR-134) |
| FR-005-AC-24 | The `prove` negotiation and engine set both include one `Linked` `verus` registration from `linked_set()`. It advertises only `operation-contract` in `unbounded` mode, omits `domains`, and declares `crate` and `toolchain` option metadata. An explicitly named Verus prove item can reach the adapter. An unnamed prove item, with or without Verus option strings, and an analyze item each retain their candidate set from the registry without Verus. | Test |
| FR-005-AC-25 | A source and an admitted handoff selection of ConfigVersion's `VersionAdvances` each dispatch the exact selected postcondition to CG. The adapter forwards admitted options, resolved paths and run controls. A successful item passes its own generated artifact to verification. An item with an option, binding, target resolution or representation refusal keeps its typed stage and locus, reaches no verification and leaves valid sibling settlements intact. The Rust loop exclusion is exercised at the direct typed generation entry. | Test |
| FR-005-AC-26 | Configured `analyze` negotiation and dispatch share one `Linked` first-party `smt` registration. Its retained manifest matches the adapter's admitted pairs and `obligation_forms` and has tool name `filament-contract-codegen` and the adapter package version. A selected checked item reaches the matching FSL engine under the run's caller limits and cancellation handle. Z3 is an optional cross-check within that engine. An explicitly selected item outside the exact advertised forms keeps FSL's typed unsupported outcome without solver launch. | Test (TC-051) |

Current implementation status: the linked Kani adapter is the only `Provider`
execution adapter; the shared result carriers accept provider-specific typed
success and failure values. IR-677 generalized the shared result carrier; it
did not add a second terminal vocabulary. Callers provide `ProofCeilings`
(`memory_bytes` and `wall_clock`) during generation and execution; the driver
requires equality with the generated harness identity, and CG uses that
embedded value for bounded execution (CG FR-028). Cancellation is checked
between routed items. CG's current `execute_kani_obligation` API accepts no
cancellation handle, so an already-running harness continues until the
generated identity's `wall_clock` ceiling. Configured process-origin admission
and value-validity proof/replay execute through FR-006/FR-014. Declines,
failed-body diagnostics and refused plugin claims await QSL-4138. The FSL-to-CG
descriptor projection is covered by TC-012. The first-party execution path
remains Linked-only.

## Dependencies

- CG FR-017 and FR-028 for Kani execution evidence, optional launcher home
  directory and proof ceilings; CG FR-029 owns the terminal mapping from
  evidence and optional replay settlement.
- FSL ADR-029 PV-1 and PV-3 for provider registration and execution boundaries;
  FSL FR-075 and FR-288 for registry identity and provider-manifest
  registration; QSL-654 for per-registration domain admission and refusal.
- FR-006 defines the driver-owned process-provider seam; FR-013 defines the
  separate host, and FR-014 defines its `fsl-cli` composition.
- FSL FR-069 defines the typed terminal reader and `filament-outcome/1` remains
  the serialized outcome contract.
- QSL-490 and QSL-655 delivered trusted plugin proof and replay constructors.
  QSL-4138 tracks the missing external-provider settlement input for native
  declines, failed request-body diagnostics and refused plugin claims.
- [TC-012](../test-cases/TC-012-first-party-provider-interface.md).
- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md) defines the
  command entry point that registers and invokes providers.
- FSpec FR-350 and FR-353 own the Verus scope and checked binding. FSpec
  FR-833 owns how the crate and toolchain selections enter the native prove
  request.
