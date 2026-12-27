---
id: FR-001
title: "Orchestrate compile, backend conversion, negotiation, routing and generation"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-spec-language/ADR-011
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/ADR-012
    type: depends_on
  - target: ix://agent-ix/filament-contract-codegen/FR-019
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-834
    type: references
---
# FR-001: Orchestrate compile, backend conversion, negotiation, routing and generation

## Description

The driver SHALL run one request through these steps, in this order (FSL
ADR-011 T-13, ADR-012 §7.2):

1. S1 to S4 through FSL's typed `parse`, `select` and `check` operations.
   These operations and step 2 share one `Cancel` handle. `check` receives an
   empty `DependencyInput` (ADR-015 D-1): the driver does not yet support
   compiling a unit's `import`s against caller-supplied library source, so
   any `import` refuses at the intake stage,
   `missing_import`/`missing-selection`.
2. E4: FSL's `package` operation emits the `filament.checked-package/v2`
   bytes from the checked unit.
3. The `route` candidate step for each requested item.
4. The driver projects each registry descriptor with CG's
   `BackendKind::from_descriptor`. CG classifies Process-origin descriptors
   from their admitted origin; Linked descriptors still require a recognized
   Linked identity. The driver does not construct a backend kind or infer
   origin from provider bytes.
5. E7: CG `negotiate_backend_provider` over the FR-331 envelope built from
   the registry and the candidate sets.
6. The `route` routing step, after negotiation, over the items CG settled
   `supported`.
7. CG generation: one `generate_routed` call over the routed items, each
   with its request index, its checked node, its routed backend and its CG
   kind.

After the E5 hand-off and before step 3, the driver calls FSL's layer-4
bindings export (FSL FR-307) for the requested items and partitions them
into bound and refused (FR-010).

Between steps 2 and 3, the E5 hand-off: IR's checked-package reader
(`read_checked_package`) reads the emitted v2 bytes, and the driver accepts
the admitted package that E4 emitted. FSL's admission evidence receives the
same caller-owned `SpineLimits.package.emit()` ceiling used for E4, alongside
the caller's import-read limits, so dependency-closure emissions remain under
the request's selected byte ceiling.

The explicit native `generate` targets follow FSpec FR-834. For
`aot-crate`, the driver SHALL resolve the selected checked entry and
occurrence for FR-290 negotiation. When negotiation selects a linked AOT
generator, the driver SHALL compose FSL typed-plan lowering and CG Rust crate
rendering for that entry. This target takes the exact checked-package binding
from the source check or strict handoff under FSL FR-1059. The
`proof-harness` target uses the lowered Contract IR route. The
`runtime-monitor` target uses the built-in checked-clause route.

## Inputs

- The unit: source identity, display path, complete-V1 bytes, the FR-056
  domain package input and the spine stage limits.
- The registry value, built by the driver from provider manifests
  (`build_registry`) and passed as an argument.
- The backend the request names, if any (`named`). The requested items
  themselves are not a caller input: they are written from the compiled
  unit's own checked requirement records
  (`fsl_package::CheckedPackage::graph().requirements()`, keyed one per
  scalar operation application -- QSL-266), one item per record in
  occurrence-key order (`fsl_route::request::items_from_requirements`,
  FR-075). A unit with no scalar operation application writes no requirement
  record, so the driver routes nothing for it.
- The generation input: one optional context per CG backend kind. The Kani
  context is the subject path and the unwind bound. The caller
  supplies no claim map: CG derives each routed item's claim from the
  node's own operation and bound (IR-294).
  Each routed Kani item also carries its FSL requirement record, and the Kani
  context carries the package's requirement records; FR-020 owns that
  projection and its absent-record and unresolved-record faults.
- A caller-owned, cloneable FSL `Cancel` handle. The driver passes the same
  handle through `parse`, `select`, `check` and `package`; the caller may
  cancel it from another thread while a stage runs. FSL owns polling and
  returns the typed cancellation failure.
- For scalar proof generation, the caller's existing typed FSL `Call`, its
  `ObjectEnvironment`, and the same caller-owned `Cancel` handle, supplied
  with the compile input as one driver-library operation. This is an internal
  library composition input; it adds no CLI syntax. The driver does not accept
  a second caller-built package for this call.
- For function proof execution, the selected request’s retained FSL source and
  dependency selections, admitted package identity, selected function declaration
  and exact application occurrence, CG generated item and its proving-run
  `KaniObligationIdentity`, and the caller’s and proving run’s decode limits.

## Outputs

- The in-process `CheckedUnit`, the emitted v2 package, IR's admitted
  `CheckedPackageV2`, CG's settlement of every item in the CG request, in request order, each
  routed item with its `BackendId` and CG backend kind, and CG's generation
  output in ascending request index. That output's `claim_map` is the
  FR-014 claim map CG derived for the Kani group, `Some` whenever one ran;
  a caller writes it as `claim-map.json`.
- `Driven` also carries a per-item refusal member: for each requested item
  the export refused, the item's occurrence key and the export's typed
  refusal unchanged, in driver request order. The member is empty when every
  item is bound. A partly bound package therefore returns its settled items
  and each refused item's refusal in one completed result.
- The two halves of `Driven` join on the item's original driver request
  index. Settlements and generation output stay keyed by that index, so an
  omitted refused item leaves a gap and C keeps driver index 2 when B (index
  1) is omitted; the refusal member carries the occurrence key and that same
  driver index. The FR-330 position vector keeps one position per original
  request item (FR-001-AC-15). A refused item's position is an excluded
  position: it keeps the item's `node_id`, which the admitted package already
  holds, and counts toward driver indices, but it is not in the FR-331
  envelope, is not negotiated, routed or generated, and carries no claim.
- Or one command-level refusal.
- Or a `DriverRefusal::Cancelled` result carrying the cancelled FSL stage and
  cause.
- `Driven` retains the checked unit, emitted v2 package bytes, admitted
  package and downstream results. The checked unit retains its root source
  and resolved library sources so callers can resolve diagnostic loci without
  reacquiring source data. E5 consumes the separate E4 `EmittedUnit` source
  provision; the driver releases that provision after hand-off. Under this
  requirement's empty `DependencyInput`, no library source is admitted, and
  the retained root source is bounded by the caller's
  `SpineLimits.source.source_bytes` setting.

## Behavior

- When any registered `BackendId` has no CG kind, the driver SHALL refuse
  the run with `invalid_capability`/`unknown-backend`, naming every
  unconverted `BackendId` in bytewise order, before any negotiation.
- The driver SHALL call `route` only after negotiation, and only with the
  items settled `supported`. When no item settles `supported`, it SHALL
  not call `route`.
- Types cross between FSL and CG as their wire spellings (FSL ADR-013 T-7).
- For every request item, the driver SHALL project the typed IR tag/form
  from the same admitted checked package, requirement
  record and node named by that item's FSL record, matched by occurrence key.
  It SHALL pass the form as CG's typed in-process negotiation input and
  preserve the checked form's typed identity and structure. The driver SHALL
  NOT accept a caller-computed lowerability result or refusal, classify the
  form, or infer it from display or debug text.
- Each routed item's node is the admitted package's `CheckedNodeId` whose
  structural identity (package, path, ordinal) equals the item's `NodeKey`, found by lookup. Lookup resolves node-held operand slots through their actual holding rows in the admitted package; equal raw slot bytes alone do not select a graph node. Driver requests carry the selected document-held ID unchanged. Every item's node
  comes from the same compiled package's own
  `CheckedGraph::requirements()`, and `checked` is IR's own admission of
  the bytes that same package emitted, so this
  lookup cannot miss on any input the driver itself builds a request from.
  A routed item whose node the package does not hold is not a caller
  refusal: it is an internal fault (`runtime_invariant`), reachable only
  through an E4/E5 inconsistency (E4 emitted, or E5 admitted, a graph
  missing a node FSL's own requirement record names), and the run stops
  before CG is called.
- The driver SHALL call CG generation only after routing, only for routed
  items, and not at all when nothing is routed.
- For scalar proof generation, the driver library SHALL accept the caller's
  exact FSL `Call`, `ObjectEnvironment`, and `Cancel` with the compile input
  as one production composition operation. This operation SHALL use the FSL
  compiled/emitted package and the IR-admitted view of those same emitted
  bytes. It SHALL NOT rebuild a call or package, re-emit a package for
  binding, or admit a second package.
- For each routed scalar item selected for native proof, the driver SHALL join
  the FSL `RequirementItem` to the corresponding CG driver item by its
  `request_index` and exact FSL `OccurrenceKey`. It SHALL call FSL's
  `bind_scalar_operands` with that same request's compiled/emitted package,
  unchanged `Call`, the selected item's exact function/application/occurrence,
  `ObjectEnvironment`, and `Cancel`. It SHALL retain FSL's typed binding
  result and ordered bound operands in a driver-owned per-item context keyed
  by `request_index`. Operand values SHALL follow FSL's bound operand order,
  which is the corresponding CG `ScalarObligationIdentity.arguments` order;
  operand source and ordinal data remain attached to those values. The
  limits retained for later native execution SHALL be that
  same `Call`'s value limits (`Call.accounting`) and the request storage
  bound.
  The driver SHALL NOT zip argument and operand
  vectors by position, select an occurrence by node ID alone, or take limits
  from another call.
- The driver SHALL construct CG's complete request-position vector in the
  admitted FR-330 accounting order. Each original driver request item
  the export bound contributes one CG `DriverItem` position with its exact
  admitted node and scalar result selection, whether or not routing later
  selects it; an export-refused item contributes an excluded position at its
  driver index that keeps its `node_id` and carries no claim or result
  selection; a direct
  conversion occurrence selected by that FSL item
  contributes its own `ContextRoot` position. A `ContextRoot` is not a routed
  item and SHALL create no backend settlement, claim, or output item. A FSL
  item with no conversion context uses no conversion root; the driver SHALL
  not choose a different context. The position's driver index counts only
  `DriverItem` entries; context roots do not shift request indices. CG
  receives the original E5-admitted `CheckedPackageV2` by reference alongside its
  admitted `ContractPackageV1`, complete position vector, routed items, and generation
  contexts. The driver retains that original source owner and shares it with CG claim
  forms without reconstructing or deep-copying an admitted package. The FSL `Call` and bound operands
  remain in the driver's per-item context and are not added to CG's API.
- For each generated function item selected for proof, the driver SHALL retain
  one execution context keyed by its request index. It SHALL join the FSL
  selected function declaration and exact application `OccurrenceKey`, the
  source and dependency lock that produced that declaration, the E5-admitted
  package identity, and the CG generated item’s `KaniObligationIdentity` by
  that request index and occurrence. Two selections of one node with distinct
  occurrences SHALL retain distinct contexts. The driver SHALL construct CG
  `ReplayInputs` from the retained source, dependency lock, proving-run
  accounting and stage limits, declared domains and replay limits; the smaller
  caller/proving-run byte and value decode limits apply to playback intake.
  It SHALL NOT reconstruct any identity, source, dependency selection or
  function target from caller text or proof output.
  A typed refusal from FSL selection, IR admission or CG generation SHALL be
  preserved with its owning stage. If those stages succeed but the driver
  detects a missing, duplicate or mismatched retained association, it SHALL
  return a `runtime_invariant` driver fault before provider execution or replay;
  it SHALL NOT choose another item, declaration or occurrence.
- When no scalar item is selected for routed native proof, the driver SHALL
  skip scalar binding and native execution. It SHALL select no fallback item
  or synthesize a scalar request.
- When FSL binding reports a missing or ambiguous call/occurrence as a typed
  `RunRefusal` or `BindRefusal`, the driver SHALL preserve that refusal
  unchanged. It SHALL stop the scalar generation composition before native
  execution.
- The driver SHALL preserve the owning FSL/IR/CG typed refusal when a required
  conversion context is missing or ambiguous.
- The driver SHALL treat `None` as a valid conversion context only when that
  exact FSL item has no conversion context; the driver SHALL add no conversion
  root in that case.
- When the admitted package, request position, or routed item disagree, the
  driver SHALL preserve the owning IR/CG typed refusal. A driver-detected join
  invariant failure SHALL be a typed `runtime_invariant` fault before native
  execution or replay. No path may guess a call, occurrence, context root, or
  operand order.
- A routed item whose kind has no context refuses the run with
  `invalid-request`. CG's other generation refusals map to `invalid-request`
  (a malformed Kani context), a limit refusal (`resource_exhausted`, the
  Kani item ceiling or an oversized generated source) or an internal fault
  (a kind disagreement, a duplicate request index, a duplicate harness,
  a Kani record-count mismatch, a Kani duplicate position out of range,
  an empty Kani request, a claim-map or location-map serialization failure, or an
  unknown Contract Runtime variant -- none of which the driver produces).
- A node whose operation has no derivable claim (CG's `NoDerivableClaim`)
  settles `Unsupported` with `no_derivable_claim`, naming the node and CG's
  derivation refusal, and carries no harness. It does not reject its
  siblings, and does not refuse the run.
- The per-item refusal member SHALL hold only an item the export refused. It
  holds no negotiation settlement (`invalid-request`, `unknown-backend`,
  `NoDerivableClaim`) and no scalar `RunRefusal` or `BindRefusal`;
  FR-001-AC-16 still stops the composition for the latter.
- When the export refuses a requested item, the driver SHALL record the
  refusal in the member.
- When the export refuses a requested item, the driver SHALL NOT return a
  `DriverRefusal` for it.
- When the export refuses every requested item, the driver SHALL complete the
  run with no settled item and one per-item refusal for each requested item.
- When the export fails as a whole, the driver SHALL refuse the run with the
  export's typed refusal, carrying the bindings-export step.
- When the export reports that an occurrence key the driver built names no
  requirement record, the driver SHALL treat it as a `runtime_invariant`
  internal fault at the hand-off.
- When CG package negotiation rejects the admitted package or the complete
  request positions the driver constructed from it, the driver SHALL retain
  the typed `PackageRequestError` and classify the join as a
  `runtime_invariant` fault at negotiation. An excluded driver position
  selected during generation is also a `runtime_invariant` fault, including
  when CG reports it inside a nested package or oracle error.
- When the package declares no abstraction relation, the driver SHALL skip
  the export, send every item to CG as FR-001 otherwise states, and leave the
  per-item refusal member empty.
- Each command-level refusal whose FR-272 classification is specified SHALL
  carry its step, catalog code and outcome kind: refusal, limit refusal or
  internal fault. A provider manifest that does not register, a spine
  refusal, the unknown-backend refusal, an envelope refusal whose mapping is
  specified, and an export that fails as a whole are refusals. The CG
  contract-package reader variants are governed by FR-001-AC-22. A spine
  `stage_limit_exceeded` and an IR reader limit are limit refusals. An
  upstream answer that breaks the driver's invariants is an internal fault;
  that includes IR refusing the bytes
  FSL just emitted, and a routed item naming a node the checked package does
  not hold.
- When CG returns `ContractPackageHostAllocationFailed`, the driver SHALL
  retain the complete typed `EnvelopeRefusal` and its original `stage`,
  `locus`, `form`, `requested` and `consumed` fields. It SHALL classify this
  operational failure as `runtime_invariant`, `internal-failure` (exit 30),
  an internal fault at `package_read`. It SHALL emit no package-record or
  limit diagnostic and SHALL reconstruct neither an IR failure nor a path
  from the owner's projection.
- `build_registry` registers every manifest first, then reads
  `Registry::refusals()` once: one duplicate-backend refusal per
  withdrawn identity, not one per conflicting `register` call. Repeating an
  already-conflicting manifest (A, B, then A again) does not add another
  refusal for it.
- A cancellation failure from any FSL stage propagates as a typed result.
  FSL owns its category and exit function (ADR-029 CB-4); the driver defines
  no cancellation-specific category or exit mapping.
- When E5 consumes the E4 `EmittedUnit` source provision, the driver SHALL
  release that E4 provision after hand-off.
- The driver SHALL retain the `CheckedUnit` root source for diagnostic loci.
  Under the current empty `DependencyInput`, it retains no library source,
  and its retained root-source bytes do not exceed
  `SpineLimits.source.source_bytes`.
- The driver's normal and build dependencies without linked AOT SHALL be exactly
  `fsl-analyze`, `fsl-command`, `fsl-foundation`, `fsl-model-intake`,
  `fsl-package-base`, `fsl-package-read`, `fsl-package-write`,
  `fsl-qualification`, `fsl-replay`, `fsl-replay-base`, `fsl-replay-engine`,
  `fsl-replay-planner`, `fsl-replay-settle`, `fsl-replay-spine`, `fsl-route`,
  `fsl-semantics-check`, `fsl-semantics-library`, `fsl-semantics-model`,
  `fsl-semantics-value`,
  `filament-exact`, `filament-checked`, `filament-contract-codegen`, `filament-contract-model`, `filament-contract-runtime`,
  `ix-trace-rs`, `filament-canonical`, `filament-observation`, `filament-semantic-value`, `serde`, `serde_json` and `thiserror`. The direct
  `serde_json` edge is required to project FR-331's optional `bounds` member
  from the retained caller wire into CG's typed descriptor; the driver
  preserves the wire snapshot and does not define a parallel FR-331 schema.
  The direct `filament-semantic-value` normal edge imports the existing shared
  catalog types (`Category`, `CatalogCode` and `InternalFault`) from their
  owning crate after catalog ownership moved out of FSL. This inventory
  follows that owner move; it does not authorize a FSL re-export shim or a
  new driver API.
  The direct `filament-contract-runtime` edge uses its existing `exact` feature
  for the canonical retained program and scalar arenas owned by
  [FR-015](FR-015-prepare-an-admitted-monitor-program.md) and
  [FR-017](FR-017-lower-and-retain-admitted-monitor-programs.md). RT's transitive
  normal/build closure SHALL contain no FSL package, `filament-contract-model`,
  `filament-contract-ir`, `filament-driver` or `filament-contract-codegen` backedge.
  The `fsl-replay` facade owns the default parser context used for frame replay.
  The normal `fsl-command` edge supplies the shared native-analysis lifecycle.
  The normal FSL `fsl-qualification` product edge supplies the public
  qualification host contract and complete corpus/matrix/parity assembly.
  No normal/build dependency of `filament-driver` or `fsl-cli` reaches
  `xtask` or `fsl-conformance`. The driver and CLI may reach `fsl-jit`
  transitively through FSL but neither depends on it directly. The driver adds no
  direct normal or build edge to the FSL root crate.
  The linked AOT configuration adds the FSL `fsl-aot` product dependency
  for FR-008. The same FSL, CG and Driver dependency direction applies,
  with the fixture generator outside production.
  The normal `ix-trace-rs` edge compiles the driver's production `implements`
  attributes; it is not used at runtime. This edge is permitted by ADR-011 §6.1.
  The cache boundary is specified separately in FR-001-AC-11 and FR-012.
  The normal `filament-checked` edge reaches FSL FR-400's bottom-rank owner of
  the shared checked value types: the driver reads `Capability` in analysis
  and drive projection and exposes `AdmittedIntegerDivision` in the native-run
  request. FSL's layering policy, which ADR-011 §6.1 makes authoritative for
  crate edges, lets any consumer of checked types depend on that owner, and
  FSL does not re-export its types. The edge enables no `construct` feature
  (ADR-011 FB-14).
- The driver's direct development dependencies SHALL be exactly
  `arch-lint`, `fsl-semantics-check`, `xtask`, `fsl-qualification`, `fsl-eval`,
  `filament-spec-language`, `filament-eval` and `tempfile`. The qualification
  tests enable `fsl-qualification/test-support`; the FSL root development
  edge supplies only its public version inventory. The test-only `xtask` edge
  supplies the separately owned published-FSpec fixture helper. The test-only
  `arch-lint` edge runs the workspace size ratchet.
  `fsl-semantics-check` is test-only and
  enables `test-support`.
  `fsl-analyze` is a normal edge
  ([FR-019](FR-019-prepare-the-complete-monitor-program-under-one-budget.md)
  Dependencies: `PlanRoot` and `AdmittedPlanAuthority`), and `filament-observation`
  is a normal edge because FR-019's request carries
  `filament_observation::authority::progress::View` (filament-observation FR-004,
  AC-7). These development edges grant no normal/build edge or new driver API.
  `serde_json` remains in the normal inventory above and is also used by tests.


## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-001-AC-1 | The driver's normal and build dependency set matches FSL ADR-011 §6.1 and the specified driver-layer exceptions: without linked AOT it contains exactly `fsl-analyze`, `fsl-command`, `fsl-foundation`, `fsl-model-intake`, `fsl-package-base`, `fsl-package-read`, `fsl-package-write`, `fsl-qualification`, `fsl-replay`, `fsl-replay-base`, `fsl-replay-engine`, `fsl-replay-planner`, `fsl-replay-settle`, `fsl-replay-spine`, `fsl-route`, `fsl-semantics-check`, `fsl-semantics-library`, `fsl-semantics-model`, `fsl-semantics-value`, `filament-exact`, `filament-checked`, `filament-contract-codegen`, `filament-contract-model`, `filament-contract-runtime`, `ix-trace-rs`, `filament-canonical`, `filament-observation`, `filament-semantic-value`, `serde`, `serde_json` and `thiserror`; `fsl-command` supplies native analysis, `fsl-qualification` supplies the public product qualification host/assembly, `fsl-replay-settle` supplies the typed terminal-record constructors used by provider outcome projection, no direct normal/build FSL-root edge is added, `fsl-replay` owns the default parser context, and `ix-trace-rs` compiles production `implements` attributes. `serde_json` is required for production projection of FR-331's retained optional `bounds` member and RT supplies FR-015/FR-017's native retained program/arena types. RT's normal/build closure contains no FSL package, IR/model, driver or codegen backedge. The linked AOT Driver adds exactly the `fsl-aot` product edge under FR-008. Inspect both resolved Driver graphs and confirm the linked graph has no fixture-generator edge. The driver's `filament-contract-model` is the one CG's IR crate depends on. CG's normal/build FSL edges are exactly `fsl-analyze`, `fsl-eval`, `fsl-foundation`, `fsl-model-intake`, `fsl-package`, `fsl-replay`, `fsl-replay-base`, `fsl-replay-certificate-check`, `fsl-replay-engine`, `fsl-route` and `fsl-semantics`: replay-base owns replay request/witness data used by replay adapters; replay-certificate-check owns SMT certificate decoding/types used by routed replay; fsl-route owns the shared routing vocabulary and route disposition used in routed generation. The lock holds exactly one `filament-contract-model` package, so the driver's direct edge, CG's IR crate and FSL's `fsl-package` resolve the same package id. `filament-checked` is the FSL FR-400 checked-type owner. `tests/dependency_edges.rs` asserts names and package-id cardinality; `tc_005_driver_direct_fsl_edges_match_authorized_inventory` and `tc_005_codegen_direct_fsl_edges_match_authorized_inventory` check the FSL edges independently of the main tc_005 test. | Tests (TC-005 and focused FR-001-AC-1 filters) |
| FR-001-AC-2 | A run whose registry holds a `BackendId` with no CG kind refuses before any negotiation, with `invalid_capability`/`unknown-backend` and the unconverted ids in bytewise order. | Test (TC-002) |
| FR-001-AC-3 | `route` is called only after negotiation, and only for `supported` items. | Test (TC-003) |
| FR-001-AC-4 | The steps run in the order of the Description: compile and emit, the E5 read, the candidate step, conversion, negotiation, routing, generation. | Test (TC-001) |
| FR-001-AC-5 | Each command-level refusal carries its step, catalog code and outcome kind. A `Compile` refusal's code renders `code/cause` when the refusing stage names a cause (e.g. `missing_import`/`missing-selection`), not just the bare code, including FSL's native extension refusal cause. | Test (TC-004, TC-007, TC-008) |
| FR-001-AC-6 | CG generation is called once, after routing, over the routed items only, each with its request index, its admitted `CheckedNodeId`, its routed backend and its kind; its output is keyed by request index, ascending; a missing kind context refuses the run, and a routed item naming a node the checked package does not hold is an internal fault. | Test (TC-006, TC-007) |
| FR-001-AC-7 | The E5 read receives every caller-supplied FR-056 domain package document under its supplied identity and bytes unchanged, then admits the emitted v2 bytes; an IR refusal is an internal fault at the hand-off before any backend conversion. | Test (TC-004, TC-006) |
| FR-001-AC-8 | CG generation's output carries the FR-014 claim map CG derived for the Kani group (IR-294), `Some` whenever one ran; a node whose operation has no derivable claim settles `Unsupported` with `no_derivable_claim` and does not affect its routed siblings' records or harnesses. | Test (TC-006) |
| FR-001-AC-9 | The same caller-owned `Cancel` handle is passed to FSL `parse`, `select`, `check`, `package` and E5 admission evidence; cancellation returns `DriverRefusal::Cancelled` with FSL's stage and cause, and the driver adds no category or exit mapping. | Test (TC-019) |
| FR-001-AC-10 | E5 receives the E4 `EmittedUnit` source provision; the returned `Driven` contains no `EmittedUnit`, retains the `CheckedUnit` root source for diagnostic loci, retains no library source under the current empty `DependencyInput`, and retains no more root-source bytes than `SpineLimits.source.source_bytes`. | Test (TC-019) |
| FR-001-AC-11 | The normal/build dependency closure rooted at `filament-driver` contains no `filament-cache` package. | Test (TC-005) |
| FR-001-AC-12 | For each request item, the driver's CG negotiation input carries the typed IR tag/form projected from the admitted checked requirement and node named by that same item's FSL requirement record; generation preserves that item's exact application occurrence and direct conversion-context occurrence as ordered lowering roots, including when several items share one application node. No caller-computed lowerability/refusal or display/debug-derived form substitutes for the checked form. | Test (TC-006) |
| FR-001-AC-13 | The driver's internal scalar-generation composition receives the caller's unchanged FSL `Call`, `ObjectEnvironment`, and `Cancel` with the request's compile input. FSL binding and IR admission use the package produced by that same request: the exact emitted bytes are admitted once and are not reconstructed or re-admitted. The generated result remains associated with that call and admitted package in the driver library. | Test (TC-006) |
| FR-001-AC-14 | For each routed scalar item selected for native proof, the driver joins the FSL item and CG driver item by request index and exact `OccurrenceKey`, then uses FSL `bind_scalar_operands` on that call's package and exact function/application/occurrence. Bound operands remain in FSL order, matching the CG scalar identity's argument order, with their argument source and ordinal; the native execution limits are the same call's value limits and the request storage bound. Two occurrences on one node remain distinct. No positional zip or node-only occurrence selection is permitted. | Test (TC-006) |
| FR-001-AC-15 | CG receives the original E5-admitted `CheckedPackageV2` by reference alongside its existing admitted `ContractPackageV1`, complete FR-330 position vector, routed items, and generation contexts. The driver retains and shares the original admitted source owner without reconstruction or deep copying. The position vector retains one position per original request item, in driver-index order (a `DriverItem` for each bound item, an excluded position, keeping the item's `node_id` and counted in driver indices, for each export-refused item; excluded positions are absent from the FR-331 envelope), and a separate `ContextRoot` for each selected direct conversion occurrence; context roots create no route, claim, or generated item and do not advance driver indices. The exact FSL call and bound operands remain in a driver-owned sidecar keyed by request index. | Test (TC-006) |
| FR-001-AC-16 | No selected scalar item means no scalar binding or native execution and no fallback selection. FSL's typed missing/ambiguous call or occurrence refusal is preserved unchanged. A missing/ambiguous required conversion context preserves its owning FSL/IR/CG typed refusal; `None` is valid only when the exact FSL item has no conversion context. An admitted-package/request-position/routed-item mismatch preserves the owning IR/CG typed refusal, or is a driver `runtime_invariant` fault when the driver detects an inconsistent join. Each case stops before native execution or replay and invents no call, occurrence, context root, or operand order. | Test (TC-006) |
| FR-001-AC-17 | For the FR-010-AC-4 vector, the run completes, `Driven` holds the settlements of A (driver index 0) and C (driver index 2) and B's refusal, unchanged, with its occurrence key and driver index 1 in the per-item refusal member, and no `DriverRefusal` is returned. | Test (TC-017) |
| FR-001-AC-18 | When the export refuses every requested item, `Driven` holds no settled item and one refusal in the per-item refusal member for each requested item. | Test (TC-017) |
| FR-001-AC-19 | An export that fails as a whole refuses the run with the export's typed refusal, and the refusal carries the bindings-export step. | Test (TC-017) |
| FR-001-AC-20 | An occurrence key the driver built that the export reports as naming no requirement record is a `runtime_invariant` internal fault. | Test (TC-017) |
| FR-001-AC-21 | When the package declares no abstraction relation, the driver does not call the export, every item goes to CG, and the per-item refusal member is empty. | Test (TC-017) |
| FR-001-AC-22 | When CG returns `EnvelopeRefusal::ContractPackageReadRefused`, the driver emits an FR-272 refusal diagnostic at `package_read`, retaining the complete CG projection unchanged as typed source data: `code`, `path`, `cause`, `locus`, `contract_version`, `document_pointer`, `expected` and `actual`. The diagnostic carries the same code and cause, has category `refusal`, maps `path` to the FR-274 `json_path` location, and carries `locus` as a `CheckedNodeId` payload when present; every returned code has an FR-271 row. When CG returns `ContractPackageReadIncomplete`, the driver emits `stage_limit_exceeded` at `package_read` with category `incomplete` (numeric category 22) and retains the complete CG projection unchanged (`limit_kind`, `limit`, `consumed`, `path`). The closed map is `Bytes` → `input-bytes-exceeded` / `CheckedPackageReadLimits.bytes`; `Nodes` → `node-count-exceeded` / `CheckedPackageReadLimits.nodes`; `Edges` → `edge-count-exceeded` / `CheckedPackageReadLimits.edges`; `Occurrences` → `occurrence-count-exceeded` / `CheckedPackageReadLimits.occurrences`; `Work` → `work-budget-exceeded` / `CheckedPackageReadLimits.work`. For each mapped case, `bound` is `limit`, `actual` is `consumed`, `kind` is the cause tag, `setting` is the listed limits-argument member, and `path` supplies the FR-274 `json_path` location when present (absent for `Bytes`). Although `CheckedPackageReadLimits` includes `diagnostics`, the ContractPackage reader reports no diagnostics stop. If CG nevertheless returns `Diagnostics`, the driver returns a `runtime_invariant` fault at `package_read` while retaining the CG projection unchanged, with no FR-272 limit diagnostic. An owner catalog acquisition failure is an operational `runtime_invariant` fault, retaining the native IR catalog error or CG catalog path and message unchanged; it is not a malformed-package refusal or a reader-limit diagnostic. A CG `ContractPackageHostAllocationFailed` is an operational `runtime_invariant` internal fault at `package_read`, with category `internal-failure` (exit 30). The driver retains the whole typed `EnvelopeRefusal` and its original `stage`, `locus`, `form`, `requested` and `consumed` fields unchanged, emits no package-record or limit diagnostic, and reconstructs neither an IR failure nor a source path. No reader variant is converted to the E5 result, and no other `limit_kind` branch is accepted. Registration of these limits under FR-460/FR-461 entry points/defaults is a deferred follow-up under IR-896. | Test (TC-004) |
| FR-001-AC-23 | Two generated function items that select the same checked node at different application occurrences retain two distinct contexts keyed by their original request indices. Each context contains the FSL-selected function declaration and exact occurrence, its producing source and dependency lock, the same E5-admitted package identity, and the matching CG `KaniObligationIdentity`; CG `ReplayInputs` use those retained source, lock, accounting, stage, domain and replay inputs; playback intake uses the smaller caller/proving-run byte and value decode limits. No identity or source is reconstructed from caller text or proof output. | Planned (TC-016; IR-610 E9 function producer; IR-1121 CG current-V2 function proof producer) |
| FR-001-AC-24 | A FSL selection, IR admission or CG generation refusal is preserved as that owner’s typed refusal. After all three succeed, a missing, duplicate or mismatched request-index, occurrence, package, declaration or generated-identity association returns a driver `runtime_invariant` fault before provider execution or replay, without selecting another item or fallback context. | Planned (TC-016; IR-610 E9 function producer; IR-1121 CG current-V2 function proof producer) |
| FR-001-AC-25 | The driver passes the caller's `SpineLimits.package.emit()` to FSL admission evidence at E5, preserving the exact `emit.output_bytes` value used for E4, including a caller-selected value. | Test and Inspection (TC-001) |
| FR-001-AC-26 | The normal/build dependency closure rooted at `fsl-cli` excludes `xtask` and `fsl-conformance`. The CLI may reach `fsl-jit` transitively but has no direct normal/build dependency on it. Fixtures in `tests/dependency_edges.rs` verify both the forbidden edges and the allowed transitive edge. | Test (TC-005) |
| FR-001-AC-27 | Native `generate` with a source request and an equivalent strict handoff for `aot-crate` passes the same occurrence and exact package bytes into FSL typed-plan lowering and CG rendering, with FR-290 selection before rendering. The AOT item has no Contract IR lowering call and its FR-331 archive and mappings agree across routes. | Test |

## Dependencies

- IR-1121 supplies CG’s current-V2 generated function harness and typed proving-run identity. Until it lands, the function context and provider join in AC-23/24 remain Planned; the driver cannot manufacture either value.
- FSL ADR-011 §2.1, §6.1 driver row, §7.1 and T-13; ADR-012 §7.1 and §7.2.
- FSL `fsl-replay` (typed spine lifecycle) and `fsl-route` (registry, candidate
  step, routing step).
- FSL FR-330 owns ContractPackage reader results; FSL FR-271/FR-272 own the
  reader code, cause, category and incomplete-limit diagnostic vocabulary.
  FR-460/FR-461 registration for ContractPackage and I2 reader settings is a
  deferred follow-up under IR-896.
- CG `BackendKind::from_descriptor`,
  `negotiate_backend_provider` and `generate_routed` (CG FR-022,
  FR-330, IR-293, IR-294, IR-298, IR-300, IR-302).
- FSL FR-367's `bind_scalar_operands` contract for binding the admitted call's
  named values to one exact scalar application occurrence; IR FR-049's
  context-only lowering roots; and CG's typed `ContractRequestPosition`
  accounting. These APIs retain their owning FSL, IR and CG semantics. The
  driver owns only the request-index/occurrence join and the per-item context.
- IR `filament-contract-model`: `read_checked_package`, `CheckedPackageV2`,
  `CheckedNodeId`.
- [CG FR-019](ix://agent-ix/filament-contract-codegen/FR-019) defines the typed
  IR tag/form negotiation input, refusal ownership and classification order;
  [CG TC-030](ix://agent-ix/filament-contract-codegen/TC-030) names the implemented
  and planned form selectors. The driver projects the checked IR value and
  does not implement CG's classifier.
- FSL ADR-029 LC-3 and CB-4, and FSL FR-276 cancellation semantics.
- [FR-020](FR-020-project-requirement-records-into-codegen-input.md) owns the per-occurrence requirement-record projection into CG's generation input.

## Status

Steps 1 to 7 and the E5 hand-off are implemented. The scalar call-to-routed-
generation composition in FR-001-AC-13 through FR-001-AC-16 remains planned;
it is a driver-library boundary, not a CLI extension or a FSL/CG API change.

The excluded position for an export-refused item depends on a CG change
(IR-915). Today CG requires (1) the position vector to equal the
admitted package's feature accounting, by count and by each position's
`node_id`, so dropping the refused item or giving it no node fails; (2) one
FR-331 envelope item per `DriverItem` position, so an envelope holding only
the bound items fails while the refused item keeps a counted position; and
(3) request indices numbered only over `DriverItem` positions, so an
uncounted new position kind would renumber C from 2 to 1. CG must define an
excluded position kind that satisfies the first check, is skipped by the
second and counts for the third.

The Kani claim map is derived by CG from the package and the routed node
alone (IR-294); the caller supplies no claim map, and the driver surfaces
CG's derived claim map in its output.

E5's evidence is the caller's domain package documents and the supported
profile feature. The driver supplies no artifact-byte or
artifact-digest evidence: IR no longer checks staleness against artifact
digests. Production `serde_json` use reads the optional FR-331 `bounds`
member from the retained manifest wire for CG projection; tests also use it
to assert wire shapes and parse `cargo metadata`'s JSON.

CG's Kani arm derives each routed node's operand and result bound roles
from what the node itself names (IR-298, IR-302): an operand's bound is
the `bounded_domain` typing it; a `reference` operand whose target is a
`value` node with a literal body is a literal operand instead, owning no
bound of its own (constrained to exactly its own value); and the result
bound is the domain typing the node's result, the one `bounded_domain` a
narrowing `conversion` alone narrows the node to (FSL's own shape for an
expression in a bounded context: the node's own type is the plain scalar
type, and the declared bound types a separate `conversion` node that
consumes it), or the one reachable bound that is nobody's operand. On a
FSL-emitted package:

- A unary operation over one bounded parameter (e.g. `-z` over `z: Int[0,
  9]`) settles `Supported`, ranging its one argument over `z`'s own domain.
- A binary operation with one bounded operand and one literal (e.g.
  `x + 1` over `x: Int[0, 9]`) settles `Supported`: the literal is
  constrained to exactly its own value, and `x`'s own domain ranges the
  other argument.
- A binary operation with two independently bounded operands, narrowed by
  a `conversion` to the declared result bound (e.g. `x + y` over
  `x: Int[0, 9]`, `y: Int[10, 20]`, narrowed to `Int[10, 29]`) settles
  `Supported`, ranging each argument over its own operand's domain.
- A literal that pushes every exact result outside the declared bound
  settles `Unsupported`/`ResultBoundUnreachable`, naming the reachable and
  declared ranges: no harness is rendered, since no argument assignment
  gives a result a harness could assume. Directly in the return context
  (e.g. `x + 100` into `Int[0, 10]` over `x: Int[0, 9]`), FSL's own checker
  proves the identical disjoint-interval fact first and refuses to compile
  the unit at all (`Unproved`/`unproved-range`, at the check stage), so CG
  is never called for that shape. That is one shape, not a general
  guarantee: CG's own reachability computation ignores path conditions
  (below), so the identical refusal is reached whenever the same
  arithmetic sits behind a branch FSL's checker proves dead -- `if x > 20
  then x + 100 else 0` compiles, because FSL never discharges a coercion
  inside a branch it proves unreachable, and the `+` still settles
  `Unsupported`/`ResultBoundUnreachable` when routed.

Real limits remain, all refusals rather than internal faults:

- **Path conditions are ignored, until IR-304.** CG's reachability
  computation ranges every operand over its full declared domain,
  regardless of the `if` guard that reaches it: a dead branch's arithmetic
  is checked as if it always ran (above), and a live branch fares no
  better -- `if x > 5 then x + 100 else 0` into `Int[0, 200]` settles
  `Supported`, but ranges `x` over its full `[0, 9]` domain rather than the
  guard's own `[6, 9]` (harness args `[(0, 9), (100, 100)]`, not `x`
  narrowed by the guard).
- **`RequiresBound` is not confined to a plain-`Integer` parameter.** Any
  operand that is neither bounded nor a literal reaches it, including a
  nested subexpression and a negative literal (FSL emits `-1` as a negate
  node, not an inline literal): the outer `+` of `(x + 1) + 1` over
  `Int[0, 9]` into `Int[0, 20]`; both the `*` and the negate of `x * -1`
  over `Int[1, 9]` into `Int[-9, -1]`; and the negate of `-(x + 1)`.
- A node narrowed by more than one distinct bound, or consumed by both a
  narrowing conversion and any other node, settles `Unsupported`
  (`AmbiguousBound`), until IR-304. Several narrowing conversions to the
  *same* bound dedupe and settle `Supported`; only distinct bounds are
  ambiguous.

`tests/drive.rs` covers these shapes:
`tc_001_tc_006_steps_run_in_order_through_generation` (the unary case),
`tc_006_x_plus_1_settles_supported`,
`tc_006_x_plus_y_settles_supported_with_independent_argument_bounds`,
`tc_006_x_plus_100_in_the_return_context_is_refused_at_check` and
`tc_006_x_plus_100_in_a_dead_branch_settles_result_bound_unreachable` (which
also asserts the dead branch's own `if` guard, a second routed item),
alongside the unconditional pass-through checks
(`tc_006_x_plus_1_generation_passes_through_unchanged`,
`tc_006_x_plus_y_generation_passes_through_unchanged`). The driver passes
CG's output through unchanged in every case.

CG at IR-300 (#180) also returns `RoutedGeneration::oracle_artifacts`, the
FR-014 crate the Kani arm generated (`Cargo.toml`, `src/lib.rs` and
`claim-map.json`). The driver does not yet write these out: Kani execution
is blocked on IR-301. `Driven::generation` still carries them unchanged for
a future caller.

`fsl_package::CheckedPackage::graph().requirements()` (#454, QSL-258; keyed
per scalar operation application by QSL-266, #459) is now the sole source
of the driver's requested items: `fsl_route::request::items_from_requirements`
writes one item per record, in occurrence-key order, each already carrying
the node it names, its capability kind, its extent and its candidate outcome
against the registry for the backend the request names (if any). The driver
no longer accepts a caller-supplied item list (`RequestedItem` is removed);
the only caller inputs left to name a request are the registry and the
named backend. A unit with no scalar operation application (FR-062, ADR-012
§2 "Operation application claims") writes no requirement record, so the
driver calls neither `route` nor CG generation for it.
