---
id: FR-029
title: "Take only a checked-package handoff in fsl inspect"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-driver/FR-002
    type: references
  - target: ix://agent-ix/filament-spec-language/ADR-029
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-297
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-298
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-665
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-301
    type: depends_on
---
# FR-029: Take only a checked-package handoff in fsl inspect

## Description

A user who has compiled a checked package needs one command that looks at it.
`fsl inspect` is that command, and it is the only CLI form of FSL's library
operation `inspect` (FSL ADR-029 maps the library operations inspect and
render to the one CLI verb `inspect`; FSpec FR-301 lists no `render` verb).
FSL FR-297 defines six typed views (package, node, outcome, counterexample,
trace, state graph) and FSL FR-298 limits DOT to the trace and state-graph
views. FSL FR-665 states that the handoff form "settles one input form of
`inspect` and leaves its other views to their own requirements", and FSL
specifies no CLI document for the package or node views. So the one input the
CLI serves is the handoff directory written by `fsl compile`, and its result
is FSL FR-665's verification document: the package read back by the strict
reader and checked against its selection sidecar. This requirement invents no
package, node, trace or state-graph document and gives the CLI no selector for
one. QSL-3698 ("fsl inspect: no CLI form for the package and node views
(FR-297): specify or declare none") tracks the follow-up: FSL specifies a
document form first, and a later requirement then adds it here.

## Inputs

- `fsl inspect --handoff <directory>`, with `--format text` (the default) or
  `--format json`.
- The directory is a checked-package handoff directory. A bare
  `checked-package.json` file, a source file and a request file are not
  inputs.

## Outputs

- One `filament-outcome/1` document with operation `inspect`, written as
  FSL's FR-865 text form or as JSON, and exit 0 or 20, or 30 for an internal
  failure (FR-002).
- `inspect` never exits 21: it is routed in every form.

## Behavior

- When `fsl inspect --handoff <directory>` names a handoff directory the
  strict reader admits and whose selection sidecar agrees with the package,
  the CLI SHALL write the success verification document and exit 0.
- If the directory is missing, is not a directory, or its package or sidecar
  is refused by the reader, then the CLI SHALL write the refusal document
  FSL returns and exit 20.
- If `inspect` is invoked without `--handoff`, then the CLI SHALL refuse
  `invalid-request` naming `--handoff`, exit 20, and read no file.
- If a path other than a handoff directory is given as the `--handoff`
  operand, then the CLI SHALL pass it to FSL unchanged and write the refusal
  FSL returns; the CLI makes no decision of its own about the path.
- If `--format` names a value other than `text` or `json` on `inspect`,
  including `dot`, then the CLI SHALL refuse `invalid-request` naming
  `--format` and the value, exit 20, before reading any file. DOT renders
  only trace and state-graph views (FSL FR-298), which `inspect` never
  shows, and root help SHALL NOT advertise `dot`.
- If `inspect` is given an option its option-table entry does not list,
  including a node, view or selector option, then the CLI SHALL refuse
  `invalid-request` naming it, exit 20.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-029-AC-1 | Over a handoff directory `H` written by `fsl compile` from FSL FR-665-AC-1's request, `fsl inspect --handoff H --format json` writes exactly one `filament-outcome/1` document with `operation` `inspect`, `category` `success`, empty `items`, empty `diagnostics`, `result` null and `last_stage` null, writes nothing to stderr and exits 0; `fsl inspect --handoff H` writes the FSL FR-865 text form of that document, the line `inspect: success (exit 0)`, and exits 0. | Test (TC-052) |
| FR-029-AC-2 | `fsl inspect --handoff absent --format json`, with no such path, writes one document with `operation` `inspect`, `category` `refusal`, one diagnostic whose `code` is `handoff-read` and whose `locus` is `{"kind": "input", "member": null, "operand": "absent", "pointer": null}`, nothing to stderr, exit 20; over a copy of `H` with `selection.json` removed the diagnostic code is `handoff-read` with `member` `selection.json`, exit 20. | Test (TC-052) |
| FR-029-AC-3 | Each of `fsl inspect`, `fsl inspect --format json`, `fsl inspect --format text`, `fsl inspect H` and `fsl inspect H/checked-package.json` refuses `invalid-request`, `operation` `inspect`, exit 20, with a diagnostic message that names `--handoff`, writes the refusal as the only stdout result in the selected format (text without `--format`), writes nothing to stderr, and reads no file; none of them exits 21. | Test (TC-052) |
| FR-029-AC-4 | `fsl inspect --handoff H/checked-package.json --format json`, naming the package file rather than its directory, refuses with `category` `refusal`, one diagnostic with `code` `handoff-read` and `locus` `operand` `H/checked-package.json`, `member` null, exit 20: the file is not accepted as an input. | Test (TC-052) |
| FR-029-AC-5 | `--format` on `inspect` accepts `text` and `json` and defaults to `text`; `fsl inspect --handoff H --format bogus` refuses `invalid-request`, exit 20, naming `--format` and `bogus`, as text on stdout, before reading any file. | Test (TC-052) |
| FR-029-AC-6 | `fsl inspect --handoff H --format dot`, `fsl inspect --handoff missing --format dot` and `fsl inspect --format dot` each refuse `invalid-request`, `operation` `inspect`, exit 20, naming `--format` and `dot`, as text on stdout, before reading any file. | Test (TC-052) |
| FR-029-AC-7 | Root help and `fsl inspect --help` name no `dot` value for `--format`. | Test (TC-052) |
| FR-029-AC-8 | `fsl inspect --handoff H --node X`, `fsl inspect --handoff H --view package` and `fsl inspect --handoff H --bogus` each refuse `invalid-request`, exit 20, naming the option and reading no file: the CLI offers no node or view selector. | Test (TC-052) |
| FR-029-AC-9 | Each `inspect` invocation of AC-1 to AC-8 exits 0 or 20, and no `inspect` form writes `operation-not-routed` or exits 21. | Test (TC-052) |
| FR-029-AC-10 | Root help lists `inspect` among the verbs that execute operations. | Test (TC-052) |

## Dependencies

- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md): the option
  table, refusal routing, help and exit contract; FR-002-AC-23 carries the
  byte-level evidence that the handoff form returns FSL's document.
- FSL FR-665: `inspect_handoff`, the handoff directory and the refusal locus.
- FSL FR-297 and FR-298: the six typed views and the limit of DOT to the
  trace and state-graph views.
- FSL ADR-029 CB-5 and FSpec FR-301: the verb list, which has `inspect` and
  no `render`.
- [TC-052](../test-cases/TC-052-show-a-checked-package-with-fsl-inspect.md).
