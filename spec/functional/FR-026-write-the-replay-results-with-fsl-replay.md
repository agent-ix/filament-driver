---
id: FR-026
title: "Write the replay outcome document and its text with fsl replay"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-driver/FR-002
    type: references
  - target: ix://agent-ix/filament-driver/FR-023
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-862
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-865
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-286
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-072
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-285
    type: depends_on
---
# FR-026: Write the replay outcome document and its text with fsl replay

## Description

`fsl replay <request-file>` SHALL accept the current `native-replay/2` family
and the retained-frame `native-frame-replay/2` family. It SHALL hand one `native-replay/2` request
([FSL FR-862](ix://agent-ix/filament-spec-language/FR-862)) to FSL's replay
reader through `fsl_command::command::replay_with_limits`, and write the one
FR-286 outcome document FSL returns for it: unchanged in machine mode, and in
text mode as `fsl_inspect::render_outcome` renders that same document (FSL
FR-865). Both success and refusal outcomes go to stdout, with nothing to
stderr (FR-002). The process exits with the outcome's FR-285 exit code. FR-023 states
the request's `clocks` refusal; this requirement states the verb's output.

For `native-frame-replay/2`, the driver SHALL admit the closed retained
request/envelope transport with its required `accounting_identity` and nested
`request.accounting_policy` set to `filament.value.accounting/v2`.
The fixed identity describes the one accounting
definition. Before provisioning any original input, the driver SHALL refuse an
unknown transport format, a missing or invalid accounting identity, a package
whose version or accounting identity differs from the current checked-package
contract, or either malformed or incomplete eleven-member scalar limit object.
It SHALL retain `request.accounting_limits` and `envelope.run_limits` separately
as written. The driver then provisions the original source or proved-package
inputs relative to the request file, and call Codegen's bounded reader-side
frame intake. That reader owns independent request selection and correspondence
checking before FSL's frame replay. The driver SHALL retain the existing
FR-072 replay-row projection and FR-286 outcome; it SHALL add no JSON fields
for Codegen's full typed claimed/found values. It SHALL NOT invoke a backend
or construct a producer harness, Playback or request index to read retained data.
FR-006-AC-34 supplies this family's provider-option/configuration validation
without starting a provider session; the generic replay lifecycle is unchanged.

The same transport codec SHALL persist an original typed producer request and
packet for capture before producer replay consumes them. It SHALL preserve
original source entries, document bytes, native model identities and ordered
packet metadata, without deriving producer context from the envelope. It SHALL
publish a complete transport and its request-relative files atomically under
the capture caller's existing output bound and Cancel, or return the original
typed denial/I/O failure without a completed partial artifact. This persistence
entry supplies no new CLI verb, request member or backend invocation.

### Decision: one document in both modes, rendered by FSL

The replay's outcome document carries its result: FSL FR-286 gives a replay
that runs the `result` `{"kind": "replayed", "results": [...]}`, each entry a
row of the FSpec FR-323 `results` document with its arm, settlement, value
and charges, and FSL FR-865 renders each entry as one
`result <index>: <arm> <settlement>` line. So machine mode and text mode carry
the same document, as for every other verb (FR-002), and the driver adds no
line or member of its own: a reader of the text sees what a script reads
from the JSON, and a change to the result's text is made once, in FSL.

## Inputs

- One request-file operand; files the request names resolve against its
  folder (FSL FR-862).
- Zero or more `--limit name=value` options, resolved and applied as FR-003
  specifies.
- `--format json` (machine mode) or `--format text` (the default),
  `--provider-config` and `--provider-limit` as FR-006 states.

## Outputs

- Machine mode: the FR-286 outcome document with operation `replay`, in
  ix-cli-kit's canonical JSON followed by one newline, on stdout; for a replay
  that runs its `result` is FSL's `replayed` result, for a refused replay its
  `result` is `null` and it carries the refusal's diagnostic.
- Text mode: `render_outcome`'s text of that same document on stdout.
- The FR-285 exit code of the outcome's category, in both modes.

## Behavior

- The driver SHALL write FSL's outcome document unchanged in machine mode and
  exit with FSL's exit code; when that code is not the exit code of the
  document's category, the driver SHALL exit with the internal-failure code
  and a diagnostic naming both, rather than guess.
- In text mode the driver SHALL write exactly the bytes `render_outcome`
  returns for that document with `RenderForm::Text`, and SHALL write no line
  of its own.
- The driver SHALL write a replay FSL refuses (at stage `request`, at a
  recompile stage or at replay) the same way, as the refusal's outcome
  document, with the refusal's category code.
- The driver SHALL refuse a request file whose `format` is neither
  `native-replay/2` nor `native-frame-replay/2` before FSL runs, with an outcome
  document written the same way.
- For `native-replay/2`, the driver SHALL apply each accepted `--limit` override to the matching
  exposed replay bound before calling FSL. A caller value overrides the
  request value for that bound; other request values remain unchanged.
- For `native-frame-replay/2`, the driver SHALL use accepted `--limit` values
  as the caller's grants for intake, native preparation and execution, without
  rewriting either retained request or envelope accounting. Codegen compares
  the original pair before admitting the request's effective budgets against
  those grants; the native owner applies request stage replacements/defaults
  only after that comparison.
- Every `fsl replay` invocation SHALL write either a document to stdout in
  JSON mode or the selected text rendering of its outcome to stdout in text
  mode; it SHALL write nothing to stderr for an outcome refusal.
- Before format classification or conversion into a JSON value, retained-frame
  intake SHALL perform cancellable bounded raw reading and reject duplicate
  members at every depth, including duplicate `format` members in either
  lexical order. Closed payloads SHALL reject unknown members and malformed
  scalar values before frame dispatch.
- The driver SHALL preserve original retained-frame request and envelope
  accounting values for Codegen's comparison before stage-setting replacements
  or defaults. When a raw mismatch exists, the driver SHALL emit the
  correspondence refusal even if a replacement would make the effective values
  equal. When equal raw values have an effective replacement above the caller's
  grant, the driver SHALL emit the bounds refusal instead. The driver SHALL
  dispatch no frame replay in either case.
- Original request selection SHALL remain independent of the envelope. The
  driver SHALL provision both source and package inputs through their existing
  bounded native paths, preserve document/source identity distinctions and
  duplicate-domain refusals, and poll the same operation-local cancellation
  immediately before the single frame dispatch.

## Acceptance Criteria

The replay fixture is FR-023's: the function `entry` of a unit importing
`test/plant`, compiled with `fsl compile`, and a `native-replay/2` request of
its input arm.

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-026-AC-1 | `fsl replay <request> --format json` over the fixture writes stdout byte-equal to the canonical encoding of the outcome document `fsl_command::command::run` returns in process for the same request, followed by one newline: operation `replay`, category `success`, and `result` `{"kind": "replayed", "results": [R]}` with `R`'s `arm` `input` and `settlement` `reproduced-without-witness`; exit 0. | Test (TC-042) |
| FR-026-AC-2 | The same request without `--format` writes stdout byte-equal to `render_outcome`'s text of AC-1's document, whose lines are `replay: success (exit 0) at stage replay` and `result 0: input reproduced-without-witness`; exit 0. | Test (TC-042) |
| FR-026-AC-3 | The fixture request with `clocks` added writes in machine mode one outcome document on stdout with operation `replay`, category `refusal`, `result` `null` and an `invalid-request` diagnostic, and nothing to stderr; in text mode it writes the selected text rendering of that refusal outcome to stdout and nothing to stderr. Both exit 20. | Test (TC-042) |
| FR-026-AC-4 | A `native-run/1` request handed to `fsl replay` writes the selected text rendering of the refusal outcome to stdout in text mode and one refusal document to stdout in JSON mode, with no stderr in either mode; it exits 20 with no replay run. | Test (TC-042) |
| FR-026-AC-5 | A genuine retained backend frame request/envelope supplied as `native-frame-replay/2` through a fresh CLI process, using original source inputs or the original proved-package inputs, reaches Codegen's retained reader and writes its current FR-072/FR-286 projection in canonical JSON or FSL-rendered text with the category's exit code; neither route invokes a backend or reconstructs producer-local state. | Test (TC-042) |
| FR-026-AC-6 | Duplicate members at any retained-frame transport depth, including both lexical orders of duplicate `format`, unknown members, malformed scalars and unavailable independently selected inputs refuse before frame dispatch; machine/text outcomes retain the existing stream and exit discipline. | Test (TC-042) |
| FR-026-AC-7 | Unequal raw request/envelope accounting values refuse correspondence before a stage replacement can hide the mismatch; equal raw values with an above-grant effective replacement refuse bounds. Both perform zero frame dispatches. Cancellation observed at the final pre-dispatch poll likewise performs zero dispatches. | Test (TC-042) |
| FR-026-AC-8 | The codec persists the actual typed producer wire/packet before replay consumes it, retaining original sources/documents and complete ordered identities. A fresh reader recovers the same native selection and packet semantics. Exact configured output admission succeeds; one-short admission, cancellation or I/O failure leaves no completed partial artifact. The capture records actual output size and grant without substituting a backend stream bound. | Test (TC-042) |
| FR-026-AC-9 | The writer produces a `native-frame-replay/2` transport with the fixed `accounting_identity` and `request.accounting_policy` and both complete scalar limit objects. An old `native-frame-replay/1` format refuses as `invalid-request`/`unknown-format` (exit 20) at intake before package resolution or backend selection. An absent, malformed or foreign outer or nested request accounting identity, a foreign checked-package format or accounting binding in the nested request, and an absent or malformed member of either `request.accounting_limits` or `envelope.run_limits` each refuse at that member before a request-relative provision is read or a frame replay dispatches. | Test |

## Dependencies

- FSL FR-862 owns the replay request reader and its refusals; FSL FR-286 the
  outcome document and its `replayed` result; FSL FR-072 the result rows; FSL
  FR-865 the text form.
- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md) owns the CLI's
  stream and exit discipline; [FR-023](FR-023-supply-clock-configurations-with-clocks.md)
  the replay request's `clocks` refusal.
