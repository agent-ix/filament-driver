---
id: TC-039
title: "Stream observations with the fsl monitor verb"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-025
    type: verifies
---
# TC-039: Stream observations with the fsl monitor verb

## Description

Verify that `fsl monitor` writes FSL's events as records arrive, then the
summary, exits with the summary's code, and refuses a bad request, a bad
option and a bad record as FR-025 states.

Scope: FR-025-AC-1 through FR-025-AC-10 except FR-025-AC-4 (TC-044). Ticket: QSL-2313, the driver half of QSL-1977.

## Test Procedure

1. Write the unit and a `native-monitor/1` request over `Reaches` and `Never`
   into a per-test folder (`fsl-cli/tests/monitor_cli.rs`).
2. Pipe levels 0, 1, 2, 1 and `{"end": true}` to `fsl monitor --format json`;
   assert the lines and exit 10; repeat for `Never` alone and exit 0 (AC-1).
3. Call `fsl_command::command::monitor` in process over the same records and
   compare its canonical lines with the binary's stdout (AC-2).
4. Run an unknown-clause request, a non-JSON request and no operand (AC-3).
5. (AC-4 is TC-044.)
6. Insert a record with an unknown member and compare with the library (AC-5).
7. Keep stdin open, send levels 0 and 2 and read the settling event before
   closing stdin (AC-6).
8. Run with `--input` and with stdin, then with a missing `--input` file in machine and text mode (AC-7).
9. Run the AC-1 records in text mode and assert each line and exit 10 (AC-8).
10. Run the monitor request with a matching `--limit` override and assert the
    caller value reaches the operation while other request limits remain
    unchanged.
11. Use FR-644-AC-16's timed target request with `max_event_rate: null` and
    `--limit monitor.max_activations=8`; verify the target omits
    `max_activations`, the effective activation capacity is 8, the plan is
    prepared before the first record, and the default event rate is used.
    Using the same request owner, run once with a storage budget that admits
    preparation and once with a budget one byte below the measured need. In
    the latter run, confirm that FSL's typed storage stop and stop record are
    preserved unchanged, with no record read. Verify that the owner carries
    the same bounds, storage budget and cancellation state through preparation
    and monitoring; do not count preparation work. Run the same fixture
    without `target` and confirm target-plan preparation is not invoked. Then
    give `target` an unknown member and verify the invalid-target request
    refusal in JSON and text mode against FSL's `monitor` result (AC-10;
    TC-050).

## Expected Results

- The binary's lines equal the library's; each refusal exits 20; events arrive
  before the stream ends.
- A refusal outcome is appended to stdout in the selected format, including
  after already-written events, and no refusal writes to stderr.
- Step 11: target preparation uses the caller's `monitor.max_activations` and
  the same request owner's bounds, storage budget and cancellation state as
  monitoring. A storage stop preserves FSL's typed Stop and StopRecord fields
  and exits 22 before records are read. Preparation does not count work.
  Without `target`, target-plan preparation is not invoked. The invalid-target
  refusal exits 20 and is byte-equal to FSL's document in JSON mode and to
  FSL's text rendering in text mode, with stdout only.
