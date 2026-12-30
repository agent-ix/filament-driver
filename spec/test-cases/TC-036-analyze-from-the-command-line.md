---
id: TC-036
title: "Analyze a native-analyze/1 request with the fsl binary"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-022
    type: verifies
---
# TC-036: Analyze a native-analyze/1 request with the fsl binary

## Description

Verify that `fsl analyze` reads a `native-analyze/1` request, settles each
item through the driver's negotiation, and writes FSL's `analyze` outcome
with its exit code, for each outcome a user meets: proved, refuted with a
replayable counterexample, incomplete under a limit or a deadline,
unsupported or refused per item, and a refused request.

Scope: FR-022-AC-1 through FR-022-AC-10, FR-022-AC-12 through FR-022-AC-13,
and FR-022-AC-19 through FR-022-AC-20.

## Test Procedure

1. Write the Counter request (`fsl-cli/tests/fixtures/analyze-counter.json`
   and the model, unit and snapshot beside it) into a per-test folder with
   the items each case needs.
2. Run `fsl analyze <request> --format json` and assert the category, the
   record `result`, the `aggregate` status and the exit code for the
   `Bounded` item (AC-1).
3. Run the `BelowThree` item and assert `refuted`, the counterexample entry,
   the replay target and `reproduced`, and exit 10 (AC-2).
4. Run `Bounded` with `temporal.limits.max_states` 1, and with
   `deadline_ms` 0; assert `incomplete`, the cause, no counterexample and
   exit 22 (AC-3). Repeat with `--limit temporal.limits.max_states=1` and
   assert the caller value overrides that request bound; confirm a different
   request setting is unchanged.
5. Run an item naming `no-such-backend`, and an item naming backend `en-6`,
   which serves no temporal-satisfaction form; assert the per-item
   settlement and diagnostic, and the `registry` member (AC-4, AC-8).
6. Run a malformed request in machine and text mode, a program the checker
   refuses, a snapshot the subject binding refuses, and the verb with no
   operand, an unknown option and `--provider-config` (AC-5).
7. Call `fsl_command::command::analyze` in process with
   `filament_driver::AnalyzeNegotiation` for the AC-2 request and compare
   its canonical encoding with the binary's stdout (AC-6).
8. Run the AC-2 request and an unknown-backend item in text mode and assert
   their lines and exit codes (AC-7).
9. Unit-test the negotiation over each candidate-outcome shape (AC-8).
10. Run a `native-analyze/1` request over the timed Counter subject with one
    unbounded timed-liveness item `always (holds(c.value = 0) implies
    eventually holds(c.value = 0))` on `model-time`; assert the `fsl` binary
    writes one `proved` item settled by EN-6, includes FR-632's `non_zeno`
    record member, and exits 0 (AC-12).
11. With a fixture process provider, run a refuted `value-validity` item for
    each of FR-290's five unusable-counterexample reasons. In JSON mode assert
    each item is `inconclusive`/`replay-parity`, contains exactly one
    item-level diagnostic with `code` `invalid_result`, `cause`
    `invalid-value` and the corresponding `reason`, and omits `counterexample`
    and `replay`. In text mode assert the diagnostic line follows the item
    line and uses FR-022's fixed phrase and typed reason spelling, with no
    provider-supplied message. Also run a mapped assignment that replays to a
    violation and assert it remains `refuted` (AC-13).
12. Run the `Bounded` request without route observation and confirm stderr is
    empty. Run it again with `--observe-routes`; confirm stdout is byte-equal
    to the ordinary FR-621 document and stderr is one JSON sidecar containing
    request 0/backend `en-1` at `native_entry` and non-refusing
    `native_returned` observations (AC-19).
13. Run paired `Bounded` requests with `evidence` omitted and explicitly set
    to `checked`. Confirm the ordinary item is `not-checked` without a
    certificate and the checked item is `checked` with a certificate (AC-20).

## Expected Results

- Every outcome is one document or one line, never empty output, with the
  FR-285 exit code of its category.
- The binary's machine-mode document equals the library's.
- For each unusable provider counterexample, JSON has one item-level
  `invalid_result`/`invalid-value` diagnostic and no replay or counterexample;
  text prints the fixed `provider counterexample unusable [<reason>]: ...`
  line immediately after that item's line. Provider text is absent. A
  replayable mapped assignment continues to yield `refuted`.
- A refusal outcome is written only to stdout in the selected output format;
  stderr is empty.
- Route observations appear only when explicitly requested, on stderr, and
  do not change the FR-621 stdout document.
- The CLI preserves explicit evidence selection: the ordinary request does
  not perform checking, and the checked request does.
