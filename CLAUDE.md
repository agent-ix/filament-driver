# filament-driver

Orchestrating driver: calls FSL (compile, emit, route), IR (E5 read) and CG (negotiate, generate) across repositories.

## Commands

```bash
make fmt            # format with rustfmt
make fmt-check      # verify formatting (CI gate)
make lint           # clippy with -D warnings
make test           # cargo test
make build          # build with the source-install profile
make clean          # cargo clean
make tools          # install/check rustfmt, clippy, cargo-deny, and quire
make deny           # cargo deny check licenses sources
make spec           # quire validate 'spec/**/*.md'
make examples-check # build fsl here, run the filament-examples suite (running + staged)
make ci             # fmt-check + lint + test + size-ratchet + examples-check + deny + docs + spec
```

The `fsl-cli` tests `signal_is_forwarded_after_active_cleanup_and_defaults_without_a_session`
and `plugin_session_signals_cancel_and_reap_each_active_lifecycle_stage` need
normal, unsandboxed cross-process signal and process-group permissions. A
sandbox failure can report `signal() == None` where SIGTERM/SIGINT was expected,
or exceed a bounded wait (observed in about 6–7 s in sandbox runs versus about
14 s with normal permissions). Rerun under normal, unsandboxed permissions.

## Safety scaffolding

- `clippy.toml` caps cognitive complexity / arg count
- `deny.toml` allow-lists licenses and denies unknown registries/git sources
- Workspace Clippy `undocumented_unsafe_blocks` checks safety comments. Every workspace crate also forbids unsafe code at compile time.
- `rustfmt.toml` uses 100-char width and `StdExternalCrate` import grouping. CI fails on drift.

## Layout

```
src/lib.rs                # filament-driver library root
filament-plugin-host/     # process-provider transport and lifecycle boundary
filament-cache/           # content-addressed cache implementing the driver cache interface
fsl-test-provider/        # test process provider for the provider-config tests
tests/drive.rs            # driver acceptance tests (real FSL and CG calls)
tests/dependency_edges.rs # driver package-graph assertion
fsl-cli/src/cli.rs        # user-facing command parser and handlers
fsl-cli/src/main.rs       # fsl binary entry point
fsl-cli/tests/            # CLI contract and binary process tests
fsl-lsp/                  # standalone language server and editor session tests
cli-contracts/            # separate workspace: tests a prebuilt fsl through subprocesses
tools/                    # alpha-journey-gate: runs the install and tutorial journeys
spec/                     # requirements artifacts
docs/images/              # figures.json and the generated README figures
```

## Place in the package graph

The `filament-driver` package depends on the FSL facades (`fsl-command`,
`fsl-analyze`, `fsl-replay`) and named FSL member crates (`fsl-package-*`,
`fsl-replay-*`, `fsl-semantics-*` and others), all at one FSL revision, and on
CG, IR's model crate, `filament-checked`, `filament-contract-runtime`,
`filament-observation`, `filament-semantic-value`, `filament-canonical` and
`filament-exact`. Do not add a dependency from `filament-driver` to the downstream
`filament-cache` package. The separate `fsl-cli` package depends on the driver
interface and cache package. Keep the FSL root crate `filament-spec-language`
outside the Driver library's package graph. The separate `fsl-lsp` package uses
the FSL root's authoring facade directly for checked position requests.
