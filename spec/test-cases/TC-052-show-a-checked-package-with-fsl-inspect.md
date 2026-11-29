---
id: TC-052
title: "Refuse every fsl inspect form except --handoff"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-029
    type: verifies
---
# TC-052: Refuse every fsl inspect form except --handoff

## Description

Verify that `fsl inspect` takes a handoff directory only, writes the
verification document with exit 0 or 20 and never exit 21, refuses a missing
`--handoff` naming it, refuses `--format dot` and any other unlisted value,
offers no node or view selector, and does not advertise `dot`. Scope:
FR-029-AC-1 to FR-029-AC-10. The byte equality of the document with FSL's
`inspect_handoff` stays with TC-048.

## Test Procedure

1. As TC-048 step 1, compile FSL FR-665-AC-1's request with the `handoff`
   member and call the written directory `H`.
2. Run `fsl inspect --handoff H --format json` and `fsl inspect --handoff H`.
3. Run `fsl inspect --handoff absent --format json`; copy `H` to `H1`, delete
   `H1/selection.json` and run `fsl inspect --handoff H1 --format json`.
4. Run `fsl inspect`, `fsl inspect --format json`, `fsl inspect --format text`,
   `fsl inspect H` and `fsl inspect H/checked-package.json`, with read
   permission removed on `H` (Unix) so any read of it fails.
5. Run `fsl inspect --handoff H/checked-package.json --format json`.
6. Run `fsl inspect --handoff H --format bogus`.
7. Run `fsl inspect --handoff H --format dot`, `fsl inspect --handoff missing
   --format dot` and `fsl inspect --format dot`; run `fsl --help` and
   `fsl inspect --help`.
8. Run `fsl inspect --handoff H --node X`, `fsl inspect --handoff H --view
   package` and `fsl inspect --handoff H --bogus`.
9. Collect the exit status of every run above.

Test: `cli-contracts/tests/inspect.rs` (`inspect_cases`) and
`cli-contracts/tests/messages.rs`.

## Expected Results

- Step 2: first run: stdout is one JSON document with `operation` `inspect`,
  `category` `success`, `items` `[]`, `diagnostics` `[]`, `result` null,
  `last_stage` null; stderr empty; exit 0. Second run: stdout is the line `inspect: success (exit 0)` (FSL FR-865 rule 1; no stage ran since `last_stage` is null), exit 0.
- Step 3: `absent`: `category` `refusal`, one diagnostic, `code`
  `handoff-read`, `locus` `{"kind":"input","member":null,"operand":"absent","pointer":null}`,
  exit 20. `H1`: code `handoff-read`, `member` `selection.json`, exit 20.
- Step 4: each: `invalid-request`, `operation` `inspect`, exit 20, message
  names `--handoff`, stderr empty, no read of `H` (no read failure appears in
  any document); the exit status is never 21.
- Step 5: `refusal`, code `handoff-read`, `operand` `H/checked-package.json`,
  `member` null, exit 20.
- Step 6: `invalid-request`, exit 20, text on stdout naming `--format` and
  `bogus`.
- Step 7: each run: `invalid-request`, exit 20, text on stdout naming
  `--format` and `dot`, `H` unread; neither help output names `dot` as a
  `--format` value.
- Step 8: each: `invalid-request`, exit 20, naming `--node`, `--view` and
  `--bogus` in turn; no file read.
- Step 9: every status is 0 or 20, none is 21; root help lists `inspect` among the verbs that execute operations.
