---
id: TC-028
title: "Keep the CLI package separate from the driver and compose cache and host"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-002
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-004
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-006
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-013
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-014
    type: verifies
---
# TC-028: Keep the CLI package separate from the driver and compose cache and host

## Description

Verify workspace membership, executable ownership and the CLI dependency edges,
including that the CLI composes the process host while the driver core excludes
it.

CG IR-629's typed process-backend mapping is available. Step 6 exercises the
production `--provider-config` path and selected process-provider invocation:
the configured-run composition test drives the selected route through the
host adapter, and binary-process tests cover configuration parsing and the
production entrypoint. Package-graph checks and adapter-fixture lifecycle
checks provide separate evidence. Remaining limits are later-start/hello
failure cleanup and production signal coverage for the starting and
shutdown-waiting states; the two-provider selection assertion is currently at
the configured-run composition boundary rather than one binary-process test.

Scope: FR-002-AC-3, FR-002-AC-7, FR-004-AC-13, FR-006-AC-1, FR-006-AC-3..FR-006-AC-4,
FR-006-AC-8, FR-006-AC-28,
FR-006-AC-24..FR-006-AC-27, FR-006-AC-36..FR-006-AC-37, FR-013-AC-11,
FR-013-AC-14..FR-013-AC-15,
FR-014-AC-1, FR-014-AC-2, FR-014-AC-4..FR-014-AC-7.
FR-013-AC-14 is listed to record deferral to IR-674; TC-028 does not verify
kill-on-close in this PR.

## Test Procedure

1. Run `cargo metadata --locked --offline --format-version 1` and identify the
   workspace members and package targets for `fsl-cli` and `filament-driver`.
2. Inspect normal dependency edges from `fsl-cli`; confirm they include
   `filament-driver`, `filament-cache`, `filament-plugin-host` and `ix-cli-kit`. Inspect
   the driver dependency closure and confirm it excludes both
   `filament-plugin-host` and `ix-cli-kit`.
3. Confirm exactly one workspace package provides the `fsl` binary target
   and that package is `fsl-cli`.
4. Inspect the package test layout. Confirm CLI contract and binary
   process-boundary test sources and non-executable fixtures are under the
   `fsl-cli` package. Confirm the test-only provider executable is a separate
   `publish = false` workspace package.
5. Inspect the parser definition and entry point. Confirm the CLI parsing
   definitions are implemented in `fsl-cli/src/cli.rs`, the binary entry
   point is `fsl-cli/src/main.rs`, and the `filament-driver` package's
   `src/lib.rs` does not export a `cli` module.
6. Exercise the production `fsl run --provider-config <path>` command with a
   `filament.provider-config/v1` document containing at least two entries for
   distinct fixture executables, and with `--provider-limit` values for
   `deadline_ms`, `max_frame_bytes`, `max_total_bytes`, `max_stderr_bytes`
   and `grace_ms` that differ from FSL FR-287's defaults. Each fixture SHALL
   record its executable identity, exact arguments, the `deadline_ms` it
   receives, and hello-ready marker. Hold the fixture hellos at a test barrier
   and verify both hellos are admitted before the run begins backend
   negotiation. Use the real FSL/CG route to select the second configured
   provider. Verify only that provider receives the routed request, and verify
   the process-provider dispatch receives that entry's exact executable path,
   arguments, and the run limit set's framing/stderr/cleanup limits and
   `deadline_ms`; the first provider receives no request. Verify the selected
   provider's FR-331 request contains the run's `deadline_ms`, unchanged.
   Include a separate entry with no `arguments` member and verify the executable receives
   no extra arguments. The admitted hello is the sole source of each provider
   identity; the config contains no identity field. The
   `configured_run_invokes_only_the_selected_process_and_retains_its_typed_result`
   composition test exercises selection with two real fixture providers. Binary
   process tests separately cover the production `--provider-config` entrypoint,
   duplicate-identity refusal and active-request signal cleanup.
7. Run `fsl run` without `--provider-config` and verify no process provider
   is registered or started. An explicit empty `providers` array has the same
   result. Verify the command does not read a default file, environment
   variable, or search path for provider configuration.
8. For each invalid configuration, run `fsl run
   fsl-cli/tests/fixtures/ir608-run.fsl yes --format json
   --provider-config <path>` and verify no provider process starts. Cover a
   missing or unreadable file; malformed JSON; missing or wrongly typed
   members; a missing `format` or `providers`; another `format`; an entry with
   no or a blank `path`; `arguments` that are not strings; and unknown members
   at the top level and in an entry, including `deadline_ms` and `limits`,
   which the document does not hold. Verify each refusal is the
   one FR-006-AC-24 states, exit 20, writes its refusal outcome to stdout in
   the selected format and writes nothing to stderr. Repeat with no
   `--format` to verify the default text rendering. `--provider-limit` parsing
   and its boundary values are verified by TC-041.
9. Configure two distinct executables whose admitted hellos advertise the same
   identity. Verify FSL admission is invoked normally and its typed registration
   refusal, if any, is preserved. If FSL treats identical repeated admission as
   idempotent, verify the CLI returns its existing `InvalidRequest` input
   refusal instead. In either case, verify negotiation does not start, no
   request is sent, and all started sessions are closed. The binary-process
   test `duplicate_provider_identities_refuse_before_negotiation_and_close_sessions`
   asserts the exact machine `InvalidRequest`, no request markers and shutdown
   markers for both fixture processes; the composition test checks the typed
   refusal and cleanup diagnostics.
10. Start the first configured fixture successfully, then make the later
    provider fail to start; repeat with a later provider that starts but returns
    an invalid hello. For each case, verify negotiation does not start, the
    earlier active session is closed and its process tree exits, and the
    original typed host failure is preserved without replacement.
11. Inspect the `fsl-cli` process-provider adapter wiring. Confirm it receives
   the once-admitted descriptor from the host hello admitter, passes it to the
   driver's existing FSL registry without re-admitting it, and builds no
   second registry. Confirm it connects the descriptor to the process-provider
   seam. This admission-boundary check uses an adapter fixture; the selected
   production composition path is exercised by the configured-run fixture.
12. On Linux and macOS, using an adapter fixture independent of CG routing and
   a plugin fixture that starts a descendant which remains alive, let a request finish
   normally. Confirm the CLI closes the session and the process tree exits
   before the CLI exits; if the run's `grace_ms` limit expires first,
   confirm forced cleanup completes within one second. Windows forced cleanup
   uses the existing `terminate_tree`/`terminate_job` path, but this PR does not
   verify it on Windows. AC-14 kill-on-close is deferred to IR-674.
13. On Linux and macOS, for each non-reporting plugin-session state, run one invocation
   that receives SIGINT and one that receives SIGTERM: wait for a `started`
   marker before hello is written, wait for a request-running marker, and wait
   for a shutdown-waiting marker after the shutdown frame. Confirm the CLI
   requests cancellation, waits for settlement or
   the run's `grace_ms` limit expiry, terminates any remaining process
   tree, restores the default disposition and re-raises the received signal.
   Confirm the parent observes signal termination for that exact signal (not
   an integer exit code), stdout contains no `filament-outcome/1` document, and no
   FSL cause is claimed. With no active session, confirm the CLI retains the
   platform's default signal disposition. Windows console control events are
   outside this signal guarantee. For the reporting command `fsl run`, have
   the configured provider send each signal while the requirement request
   is open. Check that cleanup reaps its descendant, the process exits 22
   and the single outcome retains the completed function result with the
   open item incomplete for `cancelled` and source `requested`. The controls
   in `fsl-cli/tests/binary_process.rs` are
   `configured_process_sigint_cleans_active_session_and_reports_cancellation`
   and `configured_process_sigterm_cleans_active_session_and_reports_cancellation`.
   The adapter tests exercise the starting and shutdown-waiting states.
14. Windows forced plugin-tree cleanup is outside this PR's verification.
    AC-14 automatic kill-on-close is deferred to IR-674; that follow-up requires
    native Windows evidence for Job Object assignment before plugin execution
    and descendant termination on owning-handle close. Do not count Linux or
    macOS results as Windows evidence.
15. Inspect the Windows host startup/error path in
    `filament-plugin-host/src/lib.rs` for Job Object creation and assignment
    failures. Record whether failures are distinguishable as typed start
    errors before provider dispatch and child cleanup. Runtime fault-injection
    coverage remains planned until an injectable or distinguishable failure
    seam exists; use native Windows evidence when available.
16. In a fresh install root, run `cargo install --path fsl-cli --locked
    --root <empty-root>`. Confirm `<empty-root>/bin` contains exactly `fsl`.
    Run the installed `fsl --version` and confirm it exits successfully.
17. Write a model-free source with one total function, then run the installed
    `fsl check <source> --format json`; confirm a successful result. Run the
    documented `yes()` native-run sample through the installed binary and
    confirm it succeeds with value `true`.
18. Before running focused provider process tests from a fresh target, run
    `cargo build --locked -p fsl-test-provider -p filament-plugin-host` to build
    the test provider and its required sibling launcher. Then run these commands in
    sequence, using the same target directory:
    `cargo test --locked -p fsl-cli --test binary_process configured_process_normal_exit_shuts_down_active_session`,
    `cargo test --locked -p fsl-cli --test frontend_cli analyze_provider_config_settles_an_item_on_the_process_provider`,
    and `cargo test --locked -p fsl-cli --test monitor_cli provider_config_routes_the_request_items_to_the_started_plugin`.
    Confirm each test starts the built test-provider executable and passes.
19. With a valid `analyze` request and a configuration in a separate directory,
    exercise `linked_smt` with relative cvc5 and Z3 paths. Check both resolved
    paths, the one caller-owned limit set and unchanged application of the
    process-provider configuration in the same document. Omit `linked_smt`
    and verify the registry and selection are unchanged. For missing cvc5
    at the resolved path, require the item's supported disposition and typed
    `tool-unavailable` outcome. TC-051
    covers the cvc5 outcome when `z3_path` is absent.
20. With the same `analyze` route, supply null or another non-object value for
    `linked_smt`, omit `cvc5_path`, supply null, non-string or blank values
    for either path, and provide an unknown member in the selection. Require
    exit 20, the file and offending member in the selected-format refusal on
    stdout, empty stderr and no provider start. Repeat with a routed verb
    other than `analyze` using a valid `linked_smt` object. For routed `prove`
    and `generate`, require empty stdout and the diagnostic naming the file
    and `linked_smt` on stderr. For `run`, `monitor` and `replay`, require
    the selected-format refusal on stdout and empty stderr.
21. Run `analyze` on a value item selecting a managed process fixture whose
    admitted hello names backend `smt`. Have it return the same otherwise
    valid result twice, first with ordinary accounting and then with
    `cross_check_tool` containing a schema-valid Z3 identity. Pass both
    responses to `validate_fr331_response` and `convert_fr331_response`.
    Confirm each accepts the ordinary accounting and refuses the injection
    at `/accounting/0/cross_check_tool`. Check the public CLI reports the
    existing malformed-body host failure for the affected item.

The signal guarantee covers Linux/macOS handled SIGINT/SIGTERM only; it does
not cover Windows console control events, an uncatchable host kill on Unix, or
a plugin descendant that deliberately leaves the host's process group.

Test locations: `tests/dependency_edges.rs` and
`fsl-cli/tests/package_boundary.rs` already assert the CLI-to-host edge.
The package-boundary test currently asserts
`!dependencies.contains("ix-cli-kit")`, the opposite of the new CLI-to-kit
requirement, so its FR-014-AC-2 Trace tag is removed until the IR-607 code slice
inverts that assertion, verifies the positive CLI-to-kit edge, and asserts the
driver closure excludes the kit. `fsl-cli/tests/binary_process.rs` covers
production duplicate-identity refusal and active-request SIGINT and SIGTERM cleanup;
`fsl-cli/src/cli.rs` composition tests cover selected-provider dispatch and
typed-result retention. Windows-specific evidence is planned for a native Windows runner; no
Windows runtime coverage is claimed from the current Ubuntu-only CI. Native
Linux/macOS runners provide the signal evidence in step 13.

## Expected Results

- `fsl-cli` and `filament-driver` are distinct workspace packages.
- Only `fsl-cli` provides the `fsl` binary target.
- `fsl-cli` directly depends on `filament-driver`, `filament-cache`,
  `filament-plugin-host` and `ix-cli-kit`; the existing tests assert the
  CLI-to-host edge. The IR-607 code slice inverts the existing negative kit
  assertion and verifies that the driver closure has no normal or build
  dependency on the host or ix-cli-kit.
- The CLI test sources and non-executable fixtures have the specified
  `fsl-cli` ownership; the process-provider fixture executable is owned by its
  separate unpublished workspace package.
- `cargo install --path fsl-cli --locked` installs only `bin/fsl`; the
  installed version, model-free check and sample execution succeed. The
  focused provider test lane builds `fsl-test-provider` before starting it from
  the `fsl-cli` tests.
- The parser definitions and binary entry point have the specified
  `fsl-cli` locations, and the `filament-driver` package's `src/lib.rs` does
  not export a `cli` module.
- `fsl run --provider-config <path>` reads only the named provider
  document; malformed or unknown configuration fails before spawn; each
  configured provider's path and arguments, and the run's one limit set from
  `--provider-limit`, reach the selected process-provider dispatch unchanged;
  and omitting the option (or providing an empty `providers` array) registers
  and starts no process providers. The selected-provider
  route is exercised by the configured composition test; production binary
  regressions cover duplicate refusal and active-request signal cleanup. Invalid
  config refuses as FR-006-AC-24 states (`invalid-request`, or `unknown_wire`
  for another `format`), exit 20; its outcome goes to stdout in the selected
  mode and stderr remains empty. A `deadline_ms` or `limits` entry member is
  unknown and rejected before spawn.
- `analyze` resolves solver paths relative to the named configuration and
  sends a configured missing executable to linked probe settlement.
  Malformed `linked_smt` and its use on another routed verb refuse before
  any provider starts, using the verb's established preflight streams.
- With two configured providers, both hellos are admitted before negotiation;
  the second provider can be selected and receives only its routed request,
  with its exact path and arguments and the run's limits and `deadline_ms`. The hello
  descriptor remains the sole identity source.
- Distinct sessions with duplicate admitted identities cause no negotiation
  and all started sessions close. FSL registration refusals pass through
  unchanged; if FSL accepts identical registration idempotently, the CLI uses
  its existing `InvalidRequest` input refusal to fail closed.
- A later provider start or hello failure prevents negotiation, closes earlier
  active sessions and preserves the original typed host failure.
- The host hello admitter returns a once-admitted descriptor; the CLI passes it
  to the driver's existing registry without re-admission or a second registry.
- The normal process accounting control settles its result. The injected
  alternate identity causes a result-validation refusal and the item settles
  `failed` with `tool-failure` defect `malformed-body`.
- Normal CLI termination requests graceful shutdown on all supported adapter
  platforms; Linux/macOS handled SIGINT/SIGTERM close active plugin trees
  within the defined bound.
- Windows AC-14 kill-on-close is deferred to IR-674 and is neither implemented
  nor verified by this PR. Setup-failure runtime evidence also requires a
  native Windows runner and a usable failure seam.
