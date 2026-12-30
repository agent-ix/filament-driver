---
id: FR-022
title: "Analyze a native-analyze/1 request from the command line"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-driver/FR-002
    type: references
  - target: ix://agent-ix/filament-driver/FR-014
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-620
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-621
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-624
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-281
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-1019
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-750
    type: depends_on
  - target: ix://agent-ix/filament-spec-language/FR-1044
    type: depends_on
---
# FR-022: Analyze a native-analyze/1 request from the command line

## Description

`fsl analyze <request-file>` SHALL read one `native-analyze/1` request
document ([FSL FR-620](ix://agent-ix/filament-spec-language/FR-620)), have
FSL analyze its items, and write the outcome FSL writes for it: the
`analyze` document of
[FSL FR-621](ix://agent-ix/filament-spec-language/FR-621), or the
whole-request refusal of
[FSL FR-624](ix://agent-ix/filament-spec-language/FR-624). The process exits
with that outcome's FR-285 exit code.

The verb is the command-line encoding of FSL's in-process entry
`fsl_command::command::analyze`, as `fsl run` is the encoding of a
`native-run/1` request. The request document carries every analysis
setting: the program, models, supplied documents, subject, items with their
engines, fairness, reductions and limits, the shared limits and the deadline.
The driver accepts `--limit name=value` as a caller override for a matching
FSL-exposed bound; the request's value remains effective where the caller
does not supply an override. `--format`
selects the output mode, `--provider-config` names the process providers
registered beside FSL's engines (FSL FR-287, FR-635; FSpec FR-561), and
`--provider-limit` sets the run's FSpec FR-462 limits (FSL FR-287, FR-964).
`--observe-routes` opts into a separate stderr JSON sidecar for the passive
route observations supplied by FSL's C3 observer. It does not change the
FR-621 document on stdout. Each observation reports the request index,
optional backend, reached stage, the adapter's typed refusal bit when the
adapter returns, and FSL's execution class when the producer reports one.
`execution_class` is `general`, `compiled`, or `mixed`; it is `null` when
dispatch did not occur or the producer did not expose a class. The driver
copies this C3 contract value and does not infer a class from the backend or
stage. The sidecar makes no claims about exploration or predicate methods,
discovered states or transitions, or typed route declines.
The driver's request boundary preserves FSL FR-620's explicit
`"evidence": "checked"` selection as part of the request. When omitted, FSL's
ordinary request selects evidence-off; the CLI does not enable checking as a
side effect of requesting route observations.

### Decision: the driver negotiates, FSL computes the candidates

FSL's `analyze` never negotiates (FSL FR-281 "Negotiated items"). FSL builds
the engine registry from `Engines::fsl()` and the providers the caller hands it,
computes each resolved item's candidate set from it, and asks the caller to
settle the item. The driver settles it through CG's one item entry,
`negotiate_item` (FSpec FR-711), over the FR-331 manifest of that same
registry, and never chooses among several candidates.
Because the registry is the one FSL builds from its own engine set, an engine
FSL registers is reachable through `fsl analyze` with no driver change.

### Decision: the driver always registers FSL's reference hybrid provider

FSL's own engine set `Engines::fsl()` holds no hybrid provider, so a library
caller chooses whether hybrid claims are decided (FSL FR-1019, FR-750-AC-3).
The `fsl` binary is the user's entry, and a user with no external provider
installed should still get a verdict on a hybrid claim from FSL itself. The
driver therefore SHALL always pass FSL's first-party reference hybrid provider
`Engine::hybrid_reference()` among the providers it hands
`analyze_with_providers`, beside the providers `--provider-config` starts, and
negotiate over that one registry: `Engines::fsl_with_reference_hybrid()` plus
the configured providers. `Engines::fsl()` and FSL FR-750-AC-3's
`HybridProviderAbsent` settlement are unchanged; they describe the library
route without the reference provider. A configured process provider whose
`hello` advertises (`temporal-satisfaction`, `unbounded`) with `dynamics`
`["hybrid"]` is a second hybrid provider: the driver starts it as a hybrid
process engine (below), an item that names its backend routes to it, and an
item that names no backend while it is configured settles `ambiguous-backend`,
naming both, as FSL FR-1019-AC-5 states, because the driver never chooses
among candidates. `fsl run` registers the reference provider the same way
whenever it settles requirement items (FR-002).

### Decision: configured providers are started by the driver

FSL's analyze entry reads no provider configuration (FSL FR-635 "One rule for
every provider-routing entry"). The driver reads `--provider-config`, starts
each entry's executable as a `filament.plugin-wire/v1` process, admits its
`hello` manifest with origin `Process`, and hands FSL one external engine per
provider through `fsl_command::command::analyze_with_providers`, with the run's
one limit set from `--provider-limit` as `ProviderOptions` (FSL FR-964). FSL
routes, negotiates and builds the FR-331 request for the items it settles on a
provider (FSL FR-635); the driver only transports it to that process under
the set's transport limits and maps the response back. The provider's `proved`
settles `proved` (certification `trusted`); its `refuted` carries its
`counterexamples` assignment, which FSL replays before the item can settle
`refuted`; an undecided provider answer settles `inconclusive`, never `proved`.
A genuine process exit or crash retains the observed typed host failure and
settles `failed`; caller cancellation and deadline expiry retain their typed
incomplete stops (FSL FR-635, FSpec FR-291).

A non-hybrid provider advertising (`temporal-satisfaction`, `unbounded`)
SHALL register through the same external-provider arm as the value provider
(FSL FR-968). Its checked model-subject target, admitted package bytes, routed
FR-368 item and registry snapshot come from FSL's `ProviderRequest`; the driver
neither reconstructs the temporal subject nor runs a linked model checker in
place of the selected process. A manifest without hybrid dynamics is not a
hybrid provider. Its registration does not authorize bounded hybrid claims.

### Hosted qualification

The production `DriverAnalysis` host of FSL FR-567 SHALL accept the caller's
existing `AnalyzeNegotiation`, started provider engines and `ProviderOptions`.
It SHALL use them for its analysis and specialized provider-aware run calls,
through the same public operations and engine assembly used by native analysis.
The host SHALL NOT read a provider configuration or start a replacement session.
Repeated calls SHALL retain the configured provider transports and supplied
limits. Its default SHALL retain an empty configured-provider list and the
existing linked/reference provider assembly.

The hosted composition-settlement operation SHALL use FSL's original admitted
analyze execution with that same negotiation, retained providers and options. It
SHALL forward the caller's run limits, command limits, cancellation handle, actual
request index, complete settlement bytes, read limits and planner budget, and
return FSL's typed result or refusal with original sources unchanged. Original
component certification policy and cumulative native allowances SHALL remain
effective throughout settlement. FSL owns composition semantics.

### Decision: a signal is reported, not re-raised

`fsl analyze` runs as one signal-reporting session. SIGINT and SIGTERM cancel
the run's handle with cause `requested`; FSL settles the open and later items
`incomplete` with `{"kind": "cancelled", "source": "requested"}` (FSL FR-624),
and the driver writes that document and exits 22. Unlike a configured `fsl
run` (FR-006-AC-4), the signal is consumed once the run ends rather than
re-raised, because FSL FR-624 gives the cancellation an outcome.

### Current system behavior: mixed-capability providers (QSL-2234 slice)

The current QSL-2234 consuming slice temporarily refuses registration of a
process provider whose `hello` advertises both (`value-validity`, `unbounded`)
and (`temporal-satisfaction`, `unbounded`) with `dynamics` `["hybrid"]`.
This is a typed registration refusal before any item runs: its diagnostic
names the provider and both capability groups, every started provider session
is shut down, and neither capability group is silently dropped. This records
incomplete implementation of the full contract below, which still admits
such mixed manifests; it does not narrow their eligibility. A combined engine
carrying the value provider and hybrid exchange under one backend identity
needs an FSL-owned API first. That combined-provider admission remains open
under QSL-2234.

## Inputs

- One request-file operand, resolved as `fsl run` resolves its operand; files
  the request names resolve against the request file's folder (FSL FR-026).
- `--provider-config <path>`, at most once: FSpec FR-561's provider
  configuration in the driver's FR-014 shape, read before the request.
- Zero or more `--limit name=value` options, resolved and applied as FR-003
  specifies.
- `--format json` (machine mode) or `--format text` (the default).

## Outputs

- Machine mode: one `filament-outcome/1` document with `operation`
  `analyze` on stdout, encoded with ix-cli-kit's canonical JSON
  ([FR-002](FR-002-expose-driver-cli-and-outcome-contract.md)).
- Text mode: FSL FR-621's item lines on stdout, or the selected text rendering
  of FSL FR-624's refusal outcome on stdout; the verb writes nothing to
  stderr.
- The FR-285 exit code of the outcome's category.

## Behavior

- The driver SHALL call `fsl_command::command::analyze_with_providers` with
  the request path, the driver's negotiation, the providers
  (`Engine::hybrid_reference()` followed by the started providers, so only
  the reference provider without `--provider-config`) and the run's
  cancellation handle. The driver's negotiation SHALL read the manifest of
  `Engines::fsl_with_reference_hybrid()` plus the started providers, the same
  registry FSL computes the candidates from.
- For a configured provider whose admitted `hello` advertises
  (`temporal-satisfaction`, `unbounded`) with `dynamics` `["hybrid"]`, the
  driver SHALL make its engine with FSL's `Engine::hybrid_process(descriptor,
  tool, exchange)` (FSL FR-750), the exchange carrying FSL's FR-447 request
  frame bytes to the process and its FR-331 result frame bytes back, and SHALL
  put that descriptor in the negotiation manifest. FSL then settles an item
  routed to it by FR-750 "Dispatch": its `delta-complete` `unsat` covering the
  item's horizon settles `proved`, `bounded-solver`, `trusted`; a
  `refuted` settles `refuted` only after exact replay. A provider advertising
  (`value-validity`, `unbounded`) keeps the external-engine route above.
  A third-party out-of-process proof SHALL carry certification `trusted`,
  never `certified` or `uncertified` (FSL FR-290). The `uncertified` fixture
  of FSL FR-750-AC-1 is an in-process `Engine::hybrid` provider; the reference
  provider's accepted proof remains `certified`. The proof coverage, replay
  and certificate acceptance checks of FSL FR-750 and FR-751 still apply.
- The request's `deadline_ms`, SIGINT and SIGTERM cancel that handle; a signal
  cancels it with cause `requested` and the driver writes the document FSL
  returns.
- A `--provider-config` file that cannot be read or does not match its shape,
  a provider that does not start, and a provider whose manifest advertises
  neither (`value-validity`, `unbounded`) nor (`temporal-satisfaction`,
  `unbounded`) with `dynamics` `["hybrid"]` SHALL refuse with exit 20 before
  any item runs; every started provider is shut down.
- For an accepted request the driver SHALL write FSL's document unchanged in
  machine mode, and exit with FSL's exit code. When the document's `category`
  is not the category that exit code names, the driver SHALL exit with the
  internal-failure code and a diagnostic naming both, rather than guess.
- For a whole-request refusal the driver SHALL write the refusal's
  `analyze` outcome document in machine mode and its FR-865 text rendering in
  text mode, both on stdout and with no stderr output, and exit with the
  refusal's category code.
- The driver SHALL apply each accepted `--limit` override to the matching
  exposed analysis bound before calling FSL. A caller value overrides the
  request value for that bound; other request values remain unchanged.
- In text mode the driver SHALL print, per item in request order,
  `<request_index> <claim_name> <label>`, where `label` is `invalid-request`
  for an `invalid-request` disposition record (one with no `result`, or whose
  cause code is `invalid-request`) and the record's `result` otherwise, and `claim_name` is `-`
  when the item has no name, followed by the first present of the record's
  diagnostic `code/cause`, its cause and its proof-basis type. When the
  item reports independent checking status, the driver SHALL include its
  `checking=checked` or `checking=not-checked` label. The last line carries
  the document category. A cause object with a `kind` is written as that
  kind followed by ` <member>=<value>` for each member in name order: a
  scalar as its value, a list of scalars as its values joined by `,`, a
  nested object member by member as ` <member>.<inner>=<value>` and a list
  of objects by position as ` <member>.<index>.<inner>=<value>`, recursively;
  a transition (an object with an `operation`) as
  `<member>=<receiver>.<operation>(<arguments>)` with the receiver's identity
  text and the operation's declared name. Only state payloads are left out:
  the `post_states` list and every state locus (an object whose only member
  is `key`). For an item with FR-290's typed
  unusable-provider-counterexample diagnostic, the driver SHALL print one
  indented line immediately after that item's line as
  `  diagnostic: <code>/<cause>: <message>`. For this diagnostic, the
  message SHALL be `provider counterexample unusable [<reason>]: <reason
  phrase>`, where the fixed phrases are: `assignment-not-claim-parameter` →
  `assignment names a node that is not a claim parameter`;
  `claim-parameter-unassigned` → `claim parameter has no assignment`;
  `node-id-unresolved` → `assignment node id does not resolve in the
  package`; `package-graph-unreadable` → `package graph is unreadable`; and
  `parameter-value-kind-mismatch` → `assignment value has the wrong kind for
  its claim parameter`. The diagnostic line SHALL use the typed reason
  spelling and SHALL NOT include provider-supplied text.
- For a `composition` item that FSL's native `fsl-composition` backend settled
  (FSL FR-1044), the driver SHALL print, after the item line, indented lines
  that name each slot by the names the document declares and hold no JSON
  object:
  - an `interface-mismatch` counterexample as
    `  interface mismatch slot <s> <role> <dependent> on <peer>: component <C> interface <peer> <reason>`,
    `s` its `premise` and `<peer>` the interface the slot names, and no other
    line;
  - a `discharge` member as
    `  discharge rule=<rule> run=<digest> order=<slots>`, followed by
    ` fairness=<kind> <granularity> <Type>::<operation>` for each conclusion
    fairness constraint and ` environment=<name>@<digest>` for each
    environment record used, then one line per `discharges` entry: a
    `component-guarantee` entry as
    `  slot <s> <claim> (<package>): premise item <i> assumptions=<slots> used=<slots> certificate=<digest> documents=<identity>@<digest>,...`,
    naming its premise item's claim and component package, a `rely` or
    `liveness-dependency` entry as
    `  slot <s> <role> <dependent> on <peer> by slot <s'>`, a `fairness`
    entry as
    `  slot <s> fairness <guarantee> by supplies <kind> <granularity> <Type>::<operation>`,
    naming the supplied constraint that discharged it, an `environment`
    entry as `  slot <s> environment by <name>`, and an entry of any other
    role as `  slot <s> <role> by -`;
  - each `conditional_on` entry as `  conditional on <name>@<digest>`;
  - a `premise-unproved` cause as `  premise slot <s> <name>: <result>`,
    naming the slot that did not prove: a component guarantee by its premise
    item, a `rely` or `liveness-dependency` slot as `<role> <dependent> on
    <peer>`, a `fairness` slot as `fairness <guarantee> on <kind>
    <granularity> <Type>::<operation>`, the constraint it needs, and an
    `environment` slot as `environment <member>`;
  - a `replay` member as `  counterexample prefix=<steps> loop=<steps>`,
    each step the call it takes, then
    `  replay <clause> reproduced=<bool>`.

  An empty list, and a member the document does not carry, is written `-`.
  Machine mode writes these members as FSL writes them. An `assume-guarantee` composition is settled by FSL's native
  backend and never sent to a configured provider (FSL FR-1044); the driver
  adds no composition provider route of its own.
- The driver SHALL settle each item FSL hands it through CG's `negotiate_item`
  over the manifest of that registry, and apply no candidate rule
  of its own. The settlement is a pure function of that manifest and the
  candidate outcome FSL computed. The table below states the rows that entry
  settles by candidate outcome; an unbounded extent on a bounded-only candidate
  settles `requires-bound`, or `unsupported` with `unsupported_projection`/`unbounded-extent`
  when no finite bound is available.

  | Candidate outcome | Disposition | Diagnostic |
  | --- | --- | --- |
  | exactly one candidate | `supported` on that candidate | none |
  | no candidate | `unsupported` | `unsupported_projection`/`unsupported-requested-capability`, payload the item's kind |
  | several candidates, no backend named | `invalid-request` | `invalid_capability`/`ambiguous-backend` |
  | several candidates, a backend named | `invalid-request` | `invalid_capability`/`inconsistent-candidates`, payload the named backend |
  | a named backend the registry does not hold | `invalid-request` | `invalid_capability`/`unknown-backend`, payload the backend |

- When an operand is missing or extra, an option is none of `--format`,
  `--provider-config` and `--provider-limit`, or `--provider-config` has no
  path or is given twice, the driver SHALL refuse with exit 20 before any file
  is read, naming the usage.
- The driver SHALL read and refuse the `--provider-config` document and every
  `--provider-limit` as FR-006 states, before any stage runs and before any
  plugin starts.
- No `fsl analyze` invocation SHALL exit without writing a document to stdout
  in machine mode or a line to stdout or stderr in text mode.

## Acceptance Criteria

The Counter fixture is FSL FR-620's: domain package `test/counter`, the
`inc` contract, the clauses `Bounded` (`always holds(c.value <= 3)`) and
`BelowThree` (`always holds(c.value <= 2)`), and one initialization snapshot
with counter `a` at 0.

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-022-AC-1 | `fsl analyze` over the Counter request with the item `{"claim": "Bounded"}` and `--format json` writes one document with `operation` `analyze`, category `success`, one item whose record is `proved`, and `aggregate.status` `complete`, and exits 0. | Test (TC-036) |
| FR-022-AC-2 | The item `{"claim": "BelowThree"}` gives an item whose record is `refuted`, with the concrete `counterexample`, category `violation`, and exit 10. An ordinary request reports `checking: not-checked`. With `"evidence": "checked"`, the same item reports `checking: checked` and `replay` `{"target": {"state_clause": Q}, "reproduced": true}`, with `Q` ending in `BelowThree`. | Test (TC-036) |
| FR-022-AC-3 | A request whose item sets `temporal.limits.max_states` to 1 gives an `incomplete` record whose cause names `max_states`, with no `counterexample`, and exit 22; a request with `deadline_ms` 0 gives an `incomplete` record whose cause is `{"kind": "cancelled", "source": "deadline"}`, and exit 22. | Test (TC-036) |
| FR-022-AC-4 | An item naming a backend the registry does not hold settles with category `refusal` and the record diagnostic `invalid_capability`/`unknown-backend` naming the backend, exit 20; an item over the Counter fixture naming backend `en-6`, which lists no temporal-satisfaction form, settles `unsupported` with `unsupported_projection`/`unsupported-requested-capability`, exit 21 (the item kind is incidental: EN-1 serves derived deadlock-freedom since QSL-2122, and a state-graph claim over a timed subject stays unsupported until QSL-2305); neither writes empty output. | Test (TC-036) |
| FR-022-AC-5 | A malformed `native-analyze/1` document gives, in machine mode, one document with `operation` `analyze`, category `refusal`, empty `items` and one `invalid-request` diagnostic, and in text mode the selected text rendering of that refusal outcome on stdout; both exit 20 and write nothing to stderr. A program the checker refuses gives a document whose `last_stage` is the checker stage FSL names (`S3`), empty `items` and that refusal's code, and its text rendering on stdout; a snapshot naming a population the model does not declare gives the binding refusal's code with empty `items`; each exits 20 and writes nothing to stderr. A missing operand, an unknown option, or a `--provider-config` with no path or given twice refuses with exit 20 naming the usage before any file is read, with the refusal outcome in the selected format on stdout and no stderr. | Test (TC-036) |
| FR-022-AC-6 | The machine-mode stdout for the AC-2 request is byte-equal to the canonical encoding of the document `fsl_command::command::analyze` returns in process for the same request, followed by one newline. | Test (TC-036) |
| FR-022-AC-7 | In text mode the AC-2 request prints `0 BelowThree refuted` at the start of its first line, `violation` as its last line, and exits 10; an item naming an unregistered backend prints `0 Bounded invalid-request invalid_capability/unknown-backend`. | Test (TC-036) |
| FR-022-AC-8 | Each settlement row of the table holds for the driver's negotiation over a candidate outcome of that shape, except the several-candidates-with-a-named-backend row, which FSL's candidate computation does not produce; the `registry` member of an outcome lists the engines FSL registers (`en-1` among them), and the `Bounded` item's candidates are `["en-1"]`. | Test (TC-036) |
| FR-022-AC-9 | With `--provider-config` starting a process provider whose `hello` advertises (`value-validity`, `unbounded`), an item naming its backend is sent to it as one FR-331 request at the item's request index and settles `proved` with certification `trusted` when the provider answers `proved`, and `inconclusive` when it answers undecided; process transport and result-admission failures retain FR-006-AC-30 through FR-006-AC-32's typed outcomes. The document's `registry` lists the provider and `en-1`; another item is unchanged by it. A provider advertising only `bounded`, an unreadable configuration and a malformed one each refuse with exit 20. | Test (TC-036) |
| FR-022-AC-10 | SIGTERM or SIGINT while an item runs gives a document whose open and later items are `incomplete` with cause `{"kind": "cancelled", "source": "requested"}`, and exit 22. | Test (TC-036) |
| FR-022-AC-11 | With no `--provider-config`, `fsl analyze` over FSL's `examples/hybrid-braking/slow-enough.analyze.json` with `--format json` writes one item settled `proved` with certification `uncertified`, checking `not-checked`, and backend `fsl-hybrid-reference`, category `success`, exit 0, and over `too-slow.analyze.json` one item settled `refuted` with backend `fsl-hybrid-reference`, category `violation`, exit 10; neither writes `HybridProviderAbsent`, and the document's `registry` lists `fsl-hybrid-reference` and `en-1`. The process-provider half depends on FSL's `Engine::hybrid_process` (FSL FR-750): with `--provider-config` starting a fixture process provider whose `hello` advertises (`temporal-satisfaction`, `unbounded`) with `dynamics` `["hybrid"]` and that answers `delta-complete` `unsat` covering horizon 10 with certification `trusted`, the slow-enough item rewritten to name that provider's backend is sent to it as one FR-447 request and settles `proved`, `bounded-solver`, `trusted`, naming the fixture backend, exit 0, with no `ambiguous-backend`; the item naming `fsl-hybrid-reference` settles `proved`, `uncertified`, exit 0; the item naming neither settles `invalid-request` with `invalid_capability`/`ambiguous-backend` naming both backends, exit 20 (FSL FR-1019-AC-5); a provider whose `hello` advertises neither (`value-validity`, `unbounded`) nor (`temporal-satisfaction`, `unbounded`) refuses with exit 20 before any item runs; a non-hybrid provider advertising unbounded temporal satisfaction registers through the ordinary external arm, without gaining eligibility for a bounded hybrid claim. With `"evidence": "checked"`, the reference proof reports `certified`, `checked`, and its accepted certificate. | Test (TC-047) |
| FR-022-AC-12 | With no `--provider-config`, `fsl analyze` over a timed Counter subject with one item named `TimedLiveness`, whose clause is the unbounded `always (holds(c.value = 0) implies eventually holds(c.value = 0))` on `model-time`, writes one item settled `proved` by `en-6`; the record includes FR-632's `non_zeno` member, the document category is `success`, and the process exits 0. | Test |
| FR-022-AC-13 | With `--provider-config` starting a process provider that reports a refuted verdict with each FR-290 unusable-counterexample reason, the JSON item is `inconclusive`/`replay-parity`, has no `counterexample` or `replay`, and carries exactly one item-level diagnostic `{"code":"invalid_result","cause":"invalid-value","reason":R}`; text mode prints immediately after that item's line `  diagnostic: invalid_result/invalid-value: provider counterexample unusable [<R>]: <fixed reason phrase>` using FR-022's phrase for `R`, with no provider-supplied text. Mapped assignments that replay to a violation remain `refuted`. | Test (TC-036) |
| FR-022-AC-14 | A `DriverAnalysis` host supplied the existing negotiation, started provider engines and provider options registers and invokes the explicitly named provider through the public analysis operation. Two calls retain the same configured transport and deliver the supplied limits. The default host does not register that provider. Its specialized run operation uses the same configuration; caller limits, cancellation and complete result/error values remain those of the public operations (FSL FR-567-AC-12/13). | Test and Inspection |
| FR-022-AC-15 | A configured discrete process provider advertising only temporal-satisfaction/unbounded is admitted through the existing external-provider path. Through DriverAnalysis, the Counter's unbounded `always holds(c.value <= 3)` claim naming that provider reaches it as the original FR-331 model-subject item with unbounded extent. A literal nonzero process exit after receiving that request settles failed with tool-failure/nonzero-exit, internal-failure exit30 and FR-622's failed axes, retaining the selected backend and mandatory accounting; no linked proof substitutes for the exited process. A bounded hybrid claim does not become eligible for this discrete provider. | Test and Inspection |

| FR-022-AC-15 | Hosted composition settlement over source and genuine admitted-package requests uses the original FSL analyze execution with the configured negotiation, retained started providers and options. It forwards the actual request index, full settlement bytes, caller run/command limits and cancellation, read limits and planner budget; original certification policy and cumulative native allowances remain effective. Valid public premises settle, wrong-subject and unmet-assumption premises refuse, and typed command/planner refusals and original sources are returned unchanged. | Test and Inspection |
| FR-022-AC-16 | In text mode an item whose record is `unsupported` with the EN-5 cause `{"kind": "not-markov", ...}` (a workload operation whose post state is not determined) prints `<index> <claim> unsupported not-markov post_state_count=<n> transition=<receiver>.<operation>()` on its item line, with the receiver identity `a` and the operation name `inc` for the counter fixture; the line holds no `post_states`, `state` or `key` member and no base64 state key, and the exit status is the `--format json` run's. A cause with a list of scalars, such as the `cross-model-state` refusal's `models`, writes `models=<a>,<b>`, and a cause with a nested object, such as `stale-dependency`'s `requested`, writes `requested.kind=<kind> requested.name=<name>`. | Test |
| FR-022-AC-17 | Over the Counter domain package with the component packages `test/part-a` (`Bounded`), `test/part-b` (`Capped`, `always holds(c.value <= 3)`) and `test/part-g` (`Grows`, `eventually holds(c.value = 3)`), with `test/part-a` also declaring `Fenced` and `Pings` and `test/part-b` `Done`, each needing `fair weak each M::Counter::inc`, text mode prints, after each `assume-guarantee` item's line: for `SysAGRely` (`rely PB::Capped on PA::Bounded`) the `discharge` line with `order=0,1`, `  slot 0 Bounded (test/part-a): premise item 1 assumptions=- used=- ...`, `  slot 1 Capped (test/part-b): premise item 2 assumptions=0 used=- ...` and `  slot 2 rely PB::Capped on PA::Bounded by slot 0`, exit 0; for `SysAGFair`, which supplies `fair weak each M::Counter::inc`, the `discharge` line ending `fairness=weak each Counter::inc`, the slot 0 line and `  premise slot 1 Grows (test/part-g): refuted`, exit 22; for `SysAGLive` the `discharge` line, the slot 0 line, `  counterexample prefix=- loop=a.inc()` and `  replay Grows reproduced=true`, exit 10; for `SysAbsent`, whose `rely` names the undeclared `PA::Bounded`, only `  interface mismatch slot 1 rely PB::Capped on PA::Bounded: component PA interface PA::Bounded absent`, exit 10; for `SysDepAbsent`, whose `depends PB::Done on PA::Pings` names an undeclared guarantee, only `  interface mismatch slot 1 liveness-dependency PB::Done on PA::Pings: component PA interface PA::Pings absent`, exit 10; for `SysFenced`, whose guarantee `PA::Fenced` needs `fair weak each M::Counter::inc` and which supplies it, the `discharge` line ending `fairness=weak each Counter::inc`, the slot 0 and slot 1 lines, `  slot 2 rely PB::Capped on PA::Fenced by slot 0` and `  slot 3 fairness PA::Fenced by supplies weak each Counter::inc`, exit 0; for `SysUnfair`, which supplies nothing, the `discharge` line, the slot 0 and slot 1 lines and `  premise slot 2 fairness PA::Fenced on weak each Counter::inc: absent`, exit 22. Each digest is the one the machine-mode document carries, and no such line holds a JSON object. | Test |
| FR-022-AC-18 | In machine mode the same requests carry FSL's members unchanged: `SysAGRely` is `proved`, backend `fsl-composition`, certification `uncertified`, with `discharge` `rule` `assume-guarantee`, `order` `[0, 1]`, empty `fairness` and `environment`, a `sha256:` `run.digest`, and no `conditional_on`; `SysAGFair` is `inconclusive` with cause `{"kind": "premise-unproved", "premise": 1, "result": "refuted"}`; `SysAGLive` is `refuted` with `replay` `{"target": {"state_clause": "Grows"}, "reproduced": true}` and the `Grows` premise item's counterexample; `SysAbsent` is `refuted` with the `interface-mismatch` counterexample `{component: "PA", premise: 1, reason: "absent"}` and no `discharge` or `replay`. | Test |
| FR-022-AC-19 | A `Bounded` request without `--observe-routes` writes no route sidecar. With the option, stdout is byte-for-byte the same FR-621 document, and stderr contains one `fsl-analyze-route-observation/1` JSON document whose observations copy FSL's request index, optional backend, reached stage, native-adapter refusal bit and optional execution class; `execution_class` is `general`, `compiled`, `mixed`, or `null`, and the driver does not infer it. For the Counter request it includes request 0/backend `en-1` at `native_entry` and a non-refusing `native_returned`. | Test (TC-036) |
| FR-022-AC-20 | For paired Counter `Bounded` requests, omission of `evidence` yields an item with `checking` `not-checked` and no certificate; explicitly setting request `evidence` to `checked` yields `checking` `checked` with the certificate member. `--observe-routes` does not change this request selection. | Test (TC-036) |

## Dependencies

- FSL FR-620 owns the request document and its reading; FSL FR-621 owns the
  outcome document, its exit code and its text rendering; FSL FR-624 owns the
  refusal table.
- [FR-002](FR-002-expose-driver-cli-and-outcome-contract.md) owns the CLI's
  stream and exit discipline, which this verb follows.
- FSL FR-1019 defines the reference hybrid provider, `Engine::hybrid_reference()`
  and `Engines::fsl_with_reference_hybrid()`, and the hybrid-braking examples;
  FSL FR-750 defines hybrid routing and the `HybridProviderAbsent` settlement of
  the library route without it.
- The filament-examples suite records each `hybrid-systems-*` case's verdict
  through the `fsl` binary (FR-021). Its expected verdicts change with this
  decision from `HybridProviderAbsent` to the reference provider's verdicts;
  updating those records is a code change made with the driver change, not a
  requirement of this FR.
- [TC-047](../test-cases/TC-047-decide-hybrid-claims-with-the-reference-provider.md)
  verifies AC-11.
- [TC-036](../test-cases/TC-036-analyze-from-the-command-line.md) verifies
  AC-12 with the timed-liveness item.
