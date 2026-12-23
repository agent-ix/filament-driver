---
id: TC-010
title: "Apply explicit lifecycle limits and preserve limit outcomes"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-003
    type: verifies
---
# TC-010: Apply explicit lifecycle limits and preserve limit outcomes

## Description

Verify that FSL parses CLI `--limit` operands, applies exposed settings to the
selected operation, omitted values keep their defaults, and a reached limit
remains a typed incomplete outcome. FSL's `parse_operands` owns name
resolution and returns typed `SettingName` values. The driver checks stage
settings against the selected operation's bounds and applies them with
`CallerLimits::set_bound`. It applies canonical `value.*` settings to the
request's single `ValueLimits` owner. No work-count setting or compatibility
alias is accepted. The driver adds no namespace. The driver supports 64-bit
hosts; it adds no platform overflow rule, and FSL owns bound application
behavior on 32-bit hosts.

Scope: FR-003-AC-1 through FR-003-AC-17.

## Test Procedure

1. Inspect the parser and application path: the driver calls
   `fsl_foundation::setting::parse_operands` and branches on the returned
   `SettingName`. It applies stage settings with `CallerLimits::set_bound` and
   routes supported `value.*` settings into the same request `ValueLimits`
   map. Confirm there is no duplicate grammar, duplicate-detection or
   name-to-field rules.
2. Read the selected operation's FSL `SettingLimits::bounds()`. For every
   returned stage setting, pass its exact FSL name with a distinct valid value
   through `--limit`; observe that only that exposed bound changes at the
   operation boundary. Confirm a recognized stage setting absent from
   `bounds()` is refused with `invalid-request` and an operation-unavailable
   diagnostic, distinct from an unknown-name refusal.
3. Pass a retired or unknown name, a malformed
   operand and a duplicate setting. Observe each refusal before any stage with
   code `invalid-request`; unknown-name, malformed and duplicate refusals
   identify their respective causes. When multiple operands are invalid,
   confirm FSL parser refusals are reported before checking whether recognized
   settings are available to the operation. Confirm retired work-count names
   are unknown and cannot terminate a request.
4. Run an input that exceeds a chosen stage limit. Through the driver's
   typed execution wrapper, inspect the returned `LimitExceeded` configured
   bound and `setting()`; then repeat with the limit raised to fit the input.
5. Run the CLI fixtures for `analyze`, `monitor` and `replay` with a matching
   `--limit` override and without it. Verify that the caller's value reaches
   the matching operation bound, the request's other values are preserved,
   and a setting unavailable to that operation refuses before work begins.
6. For `analyze`, `monitor` and `replay`, exercise each operation-specific
   setting listed in FSL FR-255's “Lifecycle caller-limit coverage”; inspect
   that each accepted spelling changes its matching bound and that an
   unavailable recognized spelling is refused before execution. For monitor, use
   the variants in FSL PR #3532's
   `fsl-analyze/tests/it/monitor_authority.rs::complete_handoffs_measure_work_logical_storage_and_read_storage_on_one_budget`:
   dense `root_of(authored("eventually[0 ms, 3 ms] holds(c.versionNumber = 3)"), "C", &target())`
   and tick `tick_root()`. Verify the dense plan is 2,912,360 package bytes,
   1,136 nodes, and 113,158,334 cumulative read-storage bytes; verify the tick
   plan is 3,176,346 package bytes, 1,231 nodes, and 125,611,544 cumulative
   read-storage bytes. Confirm both pass with the 268435456-byte default.
   Run the tick plan with
   `--limit monitor.preparation_storage=125611543`; verify it refuses and
   names `monitor.preparation_storage` and the matching raise operand.
   Confirm monitor stops arise from value-size, named search/cardinality,
   storage, deadline or cancellation bounds; work counting does not terminate
   the request.

Test location: `src/limits.rs`, `src/execute.rs`, `fsl-cli/src/cli.rs`, and
`fsl-cli/tests/binary_process.rs`.

## Expected Results

- The explicit value replaces only its field; omitted fields retain defaults.
- Every exposed stage setting is accepted under its exact name through FSL's
  operand API and changes only the matching stage bound.
- Names not resolved by the pinned FSL parser, malformed operands and
  duplicates are refused before any stage with code `invalid-request`.
- A FSL-recognized stage setting absent from the operation's bounds is refused with
  `invalid-request` and an operation-unavailable diagnostic, not the
  unknown-name diagnostic.
- The driver adds no name parser, driver-defined namespace or aliases.
- FSL owns platform-sized bound application; the driver adds no overflow rule.
- The low limit returns FSL's typed `LimitExceeded`; the driver wrapper
  preserves its configured bound and `setting()` and has category
  `Incomplete`. The process status is selected by FSL's category exit
  function. Raising the source-byte bound to the fixture's byte length allows
  the operation to complete.
- `run`, `check`, `analyze`, `monitor` and `replay` accept the repeatable
  option; each forwards only accepted matching overrides and preserves other
  request values.
- `analyze`, `monitor` and `replay` accept exactly their operation-specific
  caller limits in FSL FR-255; recognized unsupported operation limits are
  refused before work.
- The dense and tick variants match their exact package-byte, node-count and
  read-storage measurements, both pass under the 256 MiB default, and the tick
  variant refuses at 125611543 while naming `monitor.preparation_storage`.
