# filament-driver

[![Discord](https://img.shields.io/badge/Discord-Join%20us-5865F2?logo=discord&logoColor=white)](https://discord.gg/k8DVhuYBR2)
[![Filament](https://img.shields.io/badge/Filament-Specification%20Language-1F6FEB)](https://github.com/agent-ix/filament-spec-language)

filament-driver is the `fsl` command-line tool and the Rust library behind it.
It runs a FSL specification from source to result.

It reads the source, has FSL check and package the rule, passes the checked
package to Contract IR and the code generators, and reports the result with one
exit code. It is the only component that calls both FSL and the code
generators.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.svg">
  <img alt="The fsl command takes FSL source through parse, check and compile to a checked package, and its run verb evaluates a function to an outcome with an exit code. The driver library also reads the package back, routes it, negotiates with backends, proves selected claims and generates code. The generate command remains planned." src="docs/images/hero-light.svg">
</picture>

## Getting started

Download the prebuilt `fsl` and `fsl-plugin-launch` binaries from the [latest release](https://github.com/agent-ix/filament-driver/releases/latest)
(Linux x86_64 and aarch64, macOS arm64 and x86_64). Each release carries a
`SHA256SUMS.txt`. Or build from source: `rust-toolchain.toml` pins Rust 1.100.0,
which `rustup` installs on first use. Install the `fsl` command (from the `fsl-cli` crate) and the
`fsl-plugin-launch` launcher (from the `filament-plugin-host` crate) using the
repository's locked dependencies. Set `FSL_REVISION` to the commit or release
tag revision you want to install. The driver's own release profile needs more
than 8 GB of memory, so the `CARGO_*` overrides turn off incremental builds,
debug info and link-time optimization and use 16 code-generation units:

```
FSL_REVISION=<commit or release tag>
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --git https://github.com/agent-ix/filament-driver --rev "$FSL_REVISION" --locked fsl-cli
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --git https://github.com/agent-ix/filament-driver --rev "$FSL_REVISION" --locked filament-plugin-host
```

To install from a local checkout instead, with the same overrides:

```
git clone https://github.com/agent-ix/filament-driver
cd filament-driver
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --path fsl-cli --locked
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --path filament-plugin-host --locked
```

Check the install with `fsl --version`.

Keep both binaries in the same directory. The launcher applies process memory
limits on Linux and CPU limits on Unix before executing the provider. CPU
milliseconds round up to whole seconds, the operating system's unit.

On macOS, default provider runs enforce CPU time and report that memory is not
enforced on this platform. An explicit `max_memory_bytes` setting is refused
before the provider starts.

## Commands

The binary is built from the `fsl-cli` package. Its verbs follow the FSL
command-line design:

| Verb | State | What it does |
| --- | --- | --- |
| `parse`, `check`, `compile`, `run` | works | Run the FSL stage of that name on one source file and print FSL's result document. Use `--format json`. |
| `format` | works | Print the source in FSL's canonical layout. |
| `analyze`, `monitor`, `prove`, `replay` | works | Read a `native-analyze/1`, `native-monitor/1`, `native-prove/1` or `native-replay/1` request file and print FSL's result. `prove` accepts `--require-certified` to require certified provider results. |
| `generate` | works | Read a `native-generate/1` request file and print typed per-item results; `--output` writes generated artifacts to a new directory. |
| `inspect` | works | `fsl inspect --handoff <directory>` verifies a checked-package handoff written by `compile` and prints FSL's result. It takes a handoff directory only, and `--format text` or `--format json`. |

The [`native-prove/1` route](https://github.com/agent-ix/filament-specification/blob/main/spec/functional/tooling/FR-833-carry-prove-requests-and-results-as-documents.md)
returns per-item settlements. `generate` routes `native-generate/1` and
preserves each item's target, artifact and source-map data in its outcome.

`parse` and `format` take two logical source labels followed by the file path:

```sh
fsl parse example.org requirements source.fsl --format json
fsl format example.org requirements source.fsl
```

The labels identify the source; the file path is its physical location.

`run` accepts `--engine interpreter|aot|jit` and `--limit` overrides. The
interpreter is the linked engine, and the other engines are refused before
anything runs. The command supplies an empty object environment.

Every command ends with FSL's own exit code, passed through unchanged:

| Exit code | Meaning |
| --- | --- |
| 0 | success |
| 10 | violation or undefined |
| 20 | refused |
| 21 | unsupported |
| 22 | incomplete or inconclusive |
| 30 | internal failure |

### Example

This source defines one function that always returns true:

```
language "ix:native" edition "1-draft";
profile v = "filament.value.complete/v1";
function yes using v(): Boolean pure { true }
```

Save it as `yes.fsl`, then save this request as `yes.json`. Source labels are
logical names independent of the physical file path:

```json
{"format":"native-run/1","request":{"models":[],"program":{"source":{"file":"yes.fsl","authority":"example","identity":"yes","document":"ExampleYes","formal_revision":1}},"call":{"function":"yes","arguments":[]}}}
```

Run the request; the command exits with code 0:

```
fsl run yes.json --format json
```

`fsl compile` likewise takes a `native-compile/1` request file. Run intake
accepts `--request-bytes` and `--dependent-bytes`; compile uses fixed ceilings.

Provider configuration files use the strict `filament.provider-config/v1`
shape. Each provider entry names an executable `path` and may supply an array
of string `arguments`:

```json
{"format":"filament.provider-config/v1","providers":[{"path":"./provider","arguments":["--mode","safe"]}]}
```

Pass the file with `--provider-config <path>`. The file is read only when named;
there is no discovery or ambient provider search. Invalid files and unsupported
format versions are refused before execution. Provider process limits remain
caller-owned settings and do not belong in this document. Relative executable
paths are resolved from the configuration file's directory.

## Library

The `filament-driver` library crate exposes `drive`, which runs one request
through the stages below. FSL owns the language and the generators own code
generation, and the driver is the one place that joins them.

1. Parse, select, check and package the source with FSL, sharing one `Cancel`
   handle. The result is the `checked-package/v2` bytes and their identity.
2. Read those bytes back through Contract IR's reader. The package it admits
   carries the identity FSL just emitted.
3. Write the items to negotiate from the package's own checked requirement
   records, one per record. A unit with no scalar operation application has no
   records, so nothing is routed and nothing is generated.
4. Convert every registered backend to the code generator's backend kind. An
   id with no kind refuses the run before any negotiation, naming each one.
5. Negotiate with the backend providers, then route the items settled as
   supported.
6. Ask the code generator to generate for each routed item and return its
   settlements, claim map and generated artifacts.

The registry of backends is a value the caller builds from provider manifests
and passes in.

`execute` is the smaller entry point behind `fsl run`: it compiles one
source and calls one function on the selected engine, returning FSL's typed
outcome unchanged.

## Crates

| Crate | Role |
| --- | --- |
| `filament-driver` (root) | The library: `drive`, `execute`, the registry, limits and the cache interface. Depends on FSL and the code generator. |
| `fsl-cli` | The `fsl` binary: argument parsing and the command handlers. Depends on the driver and the cache. |
| `filament-plugin-host` | The process boundary for out-of-process backend providers: framing, wire types and lifecycle for the `filament.plugin-wire/v1` protocol. |
| `filament-cache` | A content-addressed on-disk cache that implements the driver's cache interface. |

The driver defines the cache interface and the cache implements it, so the
library never depends on its own cache.

## Filament ecosystem

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/ecosystem-dark.svg">
  <img alt="The Filament repositories. The main chain runs from the standard, filament-specification, to the compiler, filament-spec-language, then filament-contract-ir, filament-contract-codegen and filament-contract-runtime. filament-spec-language also feeds filament-protocol, and filament-contract-ir feeds filament-analyze. filament-observation feeds filament-protocol and filament-mltl. Above the chain, filament-driver runs it, filament-integration tests it and filament-verification plans verification. Below it, shared libraries used throughout: filament-eval, filament-exact, filament-semantic-value, filament-walk, filament-canonical and filament-verification-contracts." src="docs/images/ecosystem-light.svg">
</picture>

filament-driver sits above the main chain and runs it. It
depends on the FSL layer crates from
[filament-spec-language](https://github.com/agent-ix/filament-spec-language),
on [filament-contract-codegen](https://github.com/agent-ix/filament-contract-codegen),
on the model crate of
[filament-contract-ir](https://github.com/agent-ix/filament-contract-ir), and on
[filament-canonical](https://github.com/agent-ix/quire-canonical) and
[filament-exact](https://github.com/agent-ix/filament-exact). No FSL, IR or
code-generator crate depends on it. It also uses `ix-cli-kit` for the
command-line exit and stream conventions.

## Building and testing

```
make fmt-check   # formatting
make lint        # clippy, warnings are errors
make test        # cargo test
make deny        # license and source policy
make spec        # quire validate over spec/
make ci          # every gate above plus doc checks
```

`make build` makes a release build. Requirements live in
[`spec/`](spec/spec.md).

## Contributing

Contributions are welcome under the contributor license agreement. See
[CONTRIBUTING.md](CONTRIBUTING.md) and [CLA.md](CLA.md).

Maintainers: see the [FSL alpha release runbook](RELEASE.md).

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
