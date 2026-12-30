---
id: FR-025
title: "Stream observations through fsl monitor"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-driver/FR-002
    type: references
  - target: ix://agent-ix/filament-driver/FR-014
    type: references
  - target: ix://agent-ix/filament-driver/FR-006
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-644
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-255
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-643
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-285
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-287
    type: depends_on
---
# FR-025: Stream observations through fsl monitor

## Description

`fsl monitor <request-file>` SHALL read one `native-monitor/1` request
([FSL FR-644](ix://agent-ix/filament-spec-language/FR-644)) and a stream of
observation records, and have FSL check the records against the request's
clauses one at a time. It writes each `filament.monitor-event/1` event to
standard output as the record that caused it is read, then the
`filament.monitor-summary/1` object, and exits with the summary's FR-285 exit
code. It no longer exits 21 with no output. Ticket: QSL-2313, the driver half of QSL-1977.

The verb is the command-line encoding of FSL's in-process entry
`fsl_command::command::monitor`. The request document carries its
request-scoped monitoring settings. The driver also accepts
`--limit name=value` as a caller override for a matching FSL-exposed bound;
the request's value remains effective where the caller does not supply an
override.

For FSL FR-644's optional `target`, `--limit monitor.max_activations=N`
supplies the required activation capacity separately from the target object.
When `target` is absent, no monitor-plan preparation occurs; when it is
present, the driver passes the preparation limits and activation capacity to
FSL, which enforces them before reading records.

### Decision: `monitor` routes its request items to the configured providers

FSL FR-287 and FR-006 give `monitor`, as a provider-routing verb, the
`--provider-config <file>` and `--provider-limit <name>=<value>` options, and
FSL FR-644 passes the started process providers to `command::monitor` by FSL
FR-635's rule. `fsl monitor` therefore accepts both options as every
provider-routing verb does: it starts the configured plugins as FR-006
states, resolves the run's provider limit set, and passes the started
providers, the limits and its production negotiator to `command::monitor`,
which settles the request's `items` on them before the first record is read
(FSL FR-644-AC-8 to FR-644-AC-11). The monitored clauses are always the
session's and never reach a provider, so a request without `items` streams
exactly as it does with no provider configured. Refusing the options would
leave a monitor request's `items` with no way to reach an external backend
from the command line, while the in-process entry settles them.

### Decision: a signal ends the stream as a cancelled run

`fsl monitor` runs as one signal-reporting session, as `fsl analyze` does
([FR-022](FR-022-analyze-a-native-analyze-request.md)). SIGINT and SIGTERM
cancel the handle passed to FSL with cause `requested`. The record stream is
read on its own thread, so the cancellation ends the stream at once even while a
read of standard input blocks; no further record is read, and the run is FSL's
cancelled monitor run. The driver retains FSL's events and original
summary of the admitted prefix, including the actual cancellation cause; the
summary is the last machine-mode line written. Text mode renders that same
summary and exits with its original exit code. An admitted violation retains
exit 10; a pending prefix cancelled by the caller exits 22. The signal is
consumed, not re-raised.

## Inputs

- One request-file operand, resolved as `fsl run` resolves its operand; files
  the request names resolve against the request file's folder.
- `--input <file>`: the record stream, JSON Lines (FSL FR-644). Without it the
  stream is standard input. At most once.
- `--alerts <path>`: a file or FIFO for alert lines. At most once.
- `--format json` or `--format text`.
- `--provider-config <file>` and `--provider-limit <name>=<value>`, as FR-006
  states for every provider-routing verb.
- Zero or more `--limit name=value` options, resolved and applied as FR-003
  specifies.
- When the request has FSL FR-644's optional `target`, the caller SHALL provide
  `monitor.max_activations` through `--limit`; that search bound is separate
  from the target object. Target-plan preparation uses the same request
  owner's size bounds, storage budget and cancellation state as the monitor.

## Outputs

- Machine mode: one canonically encoded JSON line per event, in the order FSL
  hands them over, then one line for the summary.
- Text mode: one line per event, `<record> <clause> <category> settled\|pending`,
  then one line per clause, `<clause> <category> settled\|pending`, and
  `records <n> refused <m>`. A temporal summary ends with
  `checked <n> violations <v> gaps <g>` from the corresponding FSL members.
- The exit code of the summary (FR-285). A request refused before any record is
  read writes the command-error outcome document (machine mode) or its
  selected text rendering (text mode) to stdout, and exits 20; neither mode
  writes refusal diagnostics to stderr.
- If `command::monitor` fails after events were written, the driver appends the
  `filament-outcome/1` document for that failure (machine mode) or its text
  rendering (text mode) to stdout and exits with the failure's FR-285 code,
  20 for a refusal; the events already written stay, and nothing is written
  to stderr.

## Behavior

- The driver SHALL write each event to standard output and flush it before it
  reads the next record, so a consumer sees a status change while the stream is
  still open.
- With `--alerts`, the driver SHALL open the path in append mode before reading
  any record. It SHALL append the same line it renders for stdout, including the
  newline, for each event with `settled: true` and category `violation` or
  `incomplete`, and flush the alert before it reads the next record. A closed
  stdout pipe does not stop alert delivery. An alert write or flush failure ends
  the stream with `internal-failure`, exit 30.
- The driver SHALL add no event, no member and no reordering to what FSL hands
  it; a malformed record is FSL's `refusal` event and the stream continues.
- A missing or extra operand, an unknown option, `--input` repeated or without
  a path, an `--input` file that cannot be opened, `--alerts` repeated or without
  a path, an alert path that cannot be opened, and a `--provider-config` or
  `--provider-limit` that FR-006 refuses SHALL refuse with exit 20 before
  any record is read.
- The driver SHALL accept `--provider-config` and `--provider-limit` on
  `monitor`, start the configured plugins as FR-006 states, and pass the started providers, the resolved limit set and its production
  negotiator to `command::monitor`, so the request's `items` settle on them
  (FSL FR-644 "Provider-routed items").
- The driver SHALL apply each accepted `--limit` override to the matching
  exposed monitor bound before calling FSL. A caller value overrides the
  request value for that bound; other request values remain unchanged.
- The driver SHALL pass the same request owner through target-plan preparation
  and monitoring. When the request has `target`, it SHALL pass the required
  caller-supplied `monitor.max_activations` search bound separately from the
  target. Without `target`, `monitor.max_activations` is operation-unavailable
  and its explicit use is refused before work. With `target`, FSL prepares the
  plan before reading records and enforces the owner's size and storage bounds;
  preparation does not count work. A reached bound is rendered unchanged as
  FSL's typed `stage_limit_exceeded` outcome and exits 22. A malformed target
  is rendered unchanged as FSL's `invalid-request` outcome and exits 20.
- A request that carries a `records` member is refused by FSL: `run` reads that
  batch form, `monitor` reads the stream it is given.

## Acceptance Criteria

The text summary SHALL report each routed item's claim, outcome and own checking
status after the stream totals. Checking status on the stream totals applies to
the streaming clauses.

The fixture is a record `Reading { level: Int[0, 9] }` with the infinite-trace
clauses `Reaches` (`eventually holds(r.level = 2)`) and `Never`
(`always holds(r.level < 2)`) over a `finite` trace.

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-025-AC-1 | `fsl monitor` over `Reaches` and `Never` with levels 0, 1, 2, 1 then `{"end": true}` writes event lines then one summary line and exits 10, with a `settled` `violation` event for `Never` at record 2; over `Never` alone with levels 0, 1, 0 it exits 0. | Test (TC-039) |
| FR-025-AC-2 | The lines the binary writes equal, byte for byte, the canonical encodings of the events and summary `command::monitor` hands back in process for the same request and records, and the exit code equals the summary's. | Test (TC-039) |
| FR-025-AC-3 | A request naming a clause the program lacks, a request that is not JSON, and a missing operand each exit 20 before any record is read; the first writes only the `monitor` command-error document. | Test (TC-039) |
| FR-025-AC-4 | `fsl monitor monitor.json --provider-config providers.json --input records.jsonl --format json`, over FSL FR-644-AC-8's request (the fixture unit adding `function Even using v(n: Integer): Boolean pure { n * 2 - n = n }`, `clauses` `Reaches` and `Never`, `items` `[{"claim": "Even", "kind": "value-validity", "backend": "fsl.test-recording-provider"}]`) with levels 0, 1, 2, 1, 0 and a configuration that starts `fsl-test-provider` (advertising `value-validity` `unbounded`, answering `proved`), starts the plugin, which receives a request; writes the event lines of the same command over the request without `items` and no `--provider-config`, then a summary whose `items` are each `proved` on that backend with certification `trusted` and whose `registry` names it; and exits 10. The same command with `--provider-limit deadline_ms=4096` sends the plugin a request whose `deadline_ms` is 4096; the request without `items` under `--provider-config` sends the plugin no request and writes the lines of the run without the option; no output names QSL-2132 and neither option is refused. | Test (TC-044) |
| FR-025-AC-5 | A record with an unknown member between good records gives one `refusal` event naming that record, the summary counts it, the stream continues and the output equals `command::monitor`'s. | Test (TC-039) |
| FR-025-AC-6 | With standard input held open, the event that settles `Never` is on standard output before the next record is sent or the input is closed. | Test (TC-039) |
| FR-025-AC-7 | `--input <file>` gives the same bytes and exit code as the same records on standard input; an unopenable `--input` file refuses with exit 20, and stdout holds the command-error document in machine mode or its selected text rendering in text mode, with no stderr output. | Test (TC-039) |
| FR-025-AC-8 | In text mode, over AC-1's fixture and records, stdout holds one event line `<record> <clause> <category> settled\|pending checking=not-checked` per event, then one `<clause> <category> settled\|pending checking=not-checked` line per clause, `records 5 refused 0 checking=not-checked`, and `checked 4 violations 1 gaps 0`, and the exit is 10. | Test (TC-039) |
| FR-025-AC-9 | SIGTERM or SIGINT while standard input is still open ends the run with no further record read: the driver retains the events already emitted and writes FSL's original monitor summary of the admitted prefix, including its actual `requested` cancellation cause, as the final machine-mode line; text mode renders that same summary, stderr remains empty, and the process exits with the summary's original code. Over `Never`, a pending prefix at level 0 retains one record and exits 22; a prefix at levels 0 and 2 retains both records and the admitted violation, and exits 10. | Test (TC-039) |
| FR-025-AC-10 | With an AC-1 request and no `target`, target-plan preparation is not run and the stream matches AC-1. With a valid FR-644 target whose `max_event_rate` is `null`, `--limit monitor.max_activations=8` supplies activation capacity 8 separately; preparation precedes record reading and uses the default event rate. A size or storage bound reached during preparation returns FSL's unchanged typed `stage_limit_exceeded` outcome with its kind, bound, needed value and setting, exit 22, before records are read. An invalid target returns FSL's unchanged `invalid-request` document, naming `target`, exit 20, before records are read. | Test (TC-039, TC-050) |
| FR-025-AC-11 | Over `Never` with levels 0, 2, 3, 1 and 4, `--alerts <path>` appends exactly the three violation event lines, byte-equal to the corresponding stdout lines. The first alert is readable before the caller sends the third record or closes stdin. A FIFO receives the same text alert line with stdout closed. | Test (TC-039) |
| FR-025-AC-12 | While stdin is still open, an unopenable alert path refuses with exit 20 before reading a record. A write failure on the first alert exits 30, naming `--alerts`, without waiting for another record. | Test (TC-039) |
| FR-025-AC-13 | A retained-position limit of two on FSL FR-643-AC-5's `Recent` over levels 0, 1 and 0 appends one settled `incomplete` alert identical to its stdout line. The summary marks `Recent`'s `breaches_complete` false. | Test (TC-039) |

## Dependencies

- FSL FR-644 owns the request, the record stream, the events and the summary;
  FR-643 owns the session they come from.
- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md): the outcome and
  exit contract.
