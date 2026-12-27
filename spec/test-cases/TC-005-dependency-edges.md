---
id: TC-005
title: "The dependency edges match ADR-011 §6.1 and §7.1"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-001
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-012
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-013
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-014
    type: verifies
---
# TC-005: The dependency edges match ADR-011 §6.1 and §7.1

## Description

Verify the driver's place in the crate graph from `cargo metadata`.

Scope: FR-001-AC-1, FR-001-AC-11, FR-001-AC-26, FR-012-AC-13, FR-013-AC-11,
FR-014-AC-2 and FR-014-AC-3.

## Test Procedure

1. Run `cargo metadata --locked --offline` and read the resolved graph and
   `workspace_default_members`. Count normal and build edges. Identify FSL
   packages by their source,
   `git+https://github.com/agent-ix/filament-spec-language`. Compare the driver's
   complete direct normal/build inventory and its separate direct development
   inventory with exact-set equality and package-id cardinality. Its direct FSL
   edges are `fsl-analyze`, `fsl-command`, `fsl-foundation`, `fsl-model-intake`,
   `fsl-package-base`, `fsl-package-read`, `fsl-package-write`,
   `fsl-qualification`, `fsl-replay`, `fsl-replay-base`, `fsl-replay-engine`,
   `fsl-replay-planner`, `fsl-replay-settle`, `fsl-replay-spine`, `fsl-route`,
   `fsl-semantics-check`, `fsl-semantics-library`, `fsl-semantics-model` and
   `fsl-semantics-value`. `fsl-replay` owns the default parser context; `fsl-analyze` is a normal edge
   ([FR-019](../functional/FR-019-prepare-the-complete-monitor-program-under-one-budget.md) Dependencies).
   Repeat the Driver inventory check with the supported linked AOT
   configuration. Its direct inventory adds exactly the `fsl-aot` product
   edge. Inspect that build's closure for `xtask` and `fsl-conformance` and
   verify both are absent. Check the unlinked build uses the base inventory.
2. Traverse the complete normal/build dependency closure from `filament-driver`.
   Identify `filament-cache` and inspect its direct dependency edges. Existing
   `tests/dependency_edges.rs` coverage verifies the driver/cache boundary and
   host-free driver closure.
3. Inspect the direct normal dependency edges from `fsl-cli` and confirm it
   depends on `filament-plugin-host` and `ix-cli-kit`; confirm the driver closure
   remains host-free and kit-free. The CLI-to-host edge is already asserted by
   `tests/dependency_edges.rs` and `fsl-cli/tests/package_boundary.rs`.
4. Confirm the authorised direct runtime edge and traverse RT's complete
   normal/build closure. It must contain no FSL-source package, IR/model,
   driver or codegen backedge. This dependency direction check alone is not
   evidence that monitor preparation or execution has succeeded.
5. Independently inspect codegen's direct normal/build FSL edges and compare
   their exact names and package-id cardinality with the authorized inventory:
   `fsl-analyze`, `fsl-eval`, `fsl-foundation`, `fsl-model-intake`,
   `fsl-package`, `fsl-replay`, `fsl-replay-base`,
   `fsl-replay-certificate-check`, `fsl-replay-engine`, `fsl-route` and `fsl-semantics`.
   `fsl-replay-base` owns
   replay request/witness data used by the replay adapters; the certificate
   checker owns SMT certificate decoding and certificate structures used by
   routed replay. `fsl-route` owns the shared routing vocabulary and
   `RouteDisposition` used in routed generation. This focused assertion
   verifies FR-001-AC-1 without relying on the driver-edge assertions in the
   main test.
6. In `tests/dependency_edges.rs`, run
   `tc_005_driver_edges_match_the_adr_011_allow_list` to inspect the direct
   normal and build dependencies of `fsl-cli` and traverse their full closure
   in the resolved graph. Run `cli_tooling_edge_guard_detects_each_forbidden_package`
   to exercise the same guard on fixtures with each of `fsl-jit`, `xtask` and
   `fsl-conformance` first behind `fsl-command` and then directly on `fsl-cli`.

Main test: `tests/dependency_edges.rs`,
`tc_005_driver_edges_match_the_adr_011_allow_list`.
Independent focused checks: `tc_005_driver_direct_fsl_edges_match_authorized_inventory`
and `tc_005_codegen_direct_fsl_edges_match_authorized_inventory` in the same file
(both FR-001-AC-1). They establish the driver and codegen direct FSL names and
package-id cardinality separately from the main test.

## Expected Results

- The resolved CLI graph passes the guard. The guard rejects a direct normal
  or build dependency on `fsl-jit` and permits the transitive dependency
  through `fsl-command`. It rejects both direct and transitive dependencies
  on `xtask` and `fsl-conformance` anywhere in the CLI normal/build closure.

- The driver's normal and build dependencies include exactly the FSL crates
  listed in Test Procedure step 1, plus the authorized non-FSL exceptions:
  `filament-exact`, `filament-checked`, `filament-contract-codegen`, `filament-contract-model`,
  `filament-contract-runtime`, `ix-trace-rs`, `filament-canonical`,
  `filament-observation`, `filament-semantic-value`, `serde`, `serde_json` and
  `thiserror`. The full direct inventory is exact-set asserted. In particular,
  package ownership is expressed by `fsl-package-base/read/write`, replay
  ownership by `fsl-replay` plus `fsl-replay-base/engine/planner/spine`, and
  semantics ownership by `fsl-semantics-check/library/model/value`.
  `ix-trace-rs` compiles production `implements` attributes; `serde_json` is a
  normal edge for production projection of FR-331's retained optional
  `bounds` member. The direct `filament-semantic-value` normal edge supplies
  existing shared catalog owner types after their ownership moved out of
  FSL; this is not a re-export shim or an additional driver API. The
  dependency assertion remains exact-set equality. The FSL root crate and `filament-cache` are not direct edges.
  The RT edge supplies the native program/arena types authorised by FR-015
  and FR-017, with no FSL/IR/model/driver/codegen backedge in RT's complete
  normal/build closure.
  `filament-plugin-host` is not in the driver's normal or build dependency
  closure. No package in the driver's transitive normal/build dependency
  closure is `filament-cache`.
- The driver's direct development dependencies are exactly
  `arch-lint`, `fsl-semantics-check`, `xtask`, `fsl-qualification`,
  `fsl-eval`, `filament-spec-language`, `filament-eval` and `tempfile`.
  `arch-lint` is test-only and runs the workspace size ratchet.
  `fsl-semantics-check` enables `test-support`; `fsl-analyze` is not a development edge: FR-019 takes
  it as a normal dependency for `PlanRoot` and `AdmittedPlanAuthority`.
  `filament-observation` is a normal edge because FR-019's request field
  `progress` has type `filament_observation::authority::progress::View`, issued
  under filament-observation FR-004 (AC-7). `filament-checked` is a normal edge, not a development
  edge: it is FSL FR-400's bottom-rank owner of the checked value types the
  driver reads (`Capability`) and exposes (`AdmittedIntegerDivision`), and it
  enables no `construct` feature. `serde_json` remains a normal dependency used by tests.
- The driver's `filament-contract-model` is the package CG's
  `filament-contract-ir` depends on.
- If the workspace has a `filament-cache` package, it is separate from
  `filament-driver` and depends on the driver-owned interface. No transitive
  normal/build path leads from `filament-driver` to `filament-cache`.
- The `workspace_default_members` array includes `fsl-cli`.
- When the workspace contains `fsl-cli`, the graph includes its driver
  interface and cache edges, plus direct normal edges to `filament-plugin-host`
  and `ix-cli-kit`. The direct CLI-to-host edge is already asserted by the
  current dependency test together with the CLI-to-kit edge. `ix-cli-kit`
  remains outside the driver's closure. The driver's closure
  remains cache-free and host-free.
- CG's direct normal/build edges into FSL are exactly
  `fsl-analyze`, `fsl-eval`, `fsl-foundation`, `fsl-model-intake`,
  `fsl-package`, `fsl-replay`, `fsl-replay-base`,
  `fsl-replay-certificate-check`, `fsl-replay-engine`, `fsl-route` and `fsl-semantics`. `fsl-route`
  owns the shared routing vocabulary and `RouteDisposition` used by routed
  generation. The exact-name assertion
  is paired with package-id cardinality so duplicate identities cannot be
  hidden by set equality. The independent focused test above checks these edges
  apart from the main `tc_005` test.
- The graph holds one copy of `filament-contract-model`: the driver's own
  direct dependency, CG's `filament-contract-ir` and FSL's `fsl-package` all
  resolve the same package id (by identity, not just by revision string).
