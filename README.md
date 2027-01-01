# filament-driver

[![Discord](https://img.shields.io/badge/Discord-Join%20us-5865F2?logo=discord&logoColor=white)](https://discord.gg/k8DVhuYBR2)
[![Filament](https://img.shields.io/badge/Filament-Specification%20Language-1F6FEB)](https://github.com/agent-ix/filament-spec-language)

filament-driver is the `fsl` command-line tool and the Rust library behind it.
It runs a FSL specification from source to result.

It reads the source, has FSL check and package the rule, passes the checked
package to Contract IR and the code generators, and reports the result with one
exit code.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.svg">
  <img alt="The fsl command takes FSL source through parse, check and compile to a checked package, and its run verb evaluates a function to an outcome with an exit code. The driver library reads the package back, routes it, negotiates with backends and generates code. The prove and generate verbs read request files and return per-item results." src="docs/images/hero-light.svg">
</picture>

## Getting started

Download the archive for your platform and `SHA256SUMS.txt` from the
[latest release](https://github.com/agent-ix/filament-driver/releases/latest).
Archives exist for Linux x86_64 and aarch64 and for macOS arm64.
Each holds `fsl` and the `fsl-plugin-launch` launcher. With the GitHub CLI, on
macOS arm64:

```sh
gh release download --repo agent-ix/filament-driver \
  --pattern '*-aarch64-apple-darwin.tar.gz' --pattern SHA256SUMS.txt
shasum -a 256 --check --ignore-missing SHA256SUMS.txt
tar -xzf fsl-*-aarch64-apple-darwin.tar.gz
./fsl --version
```

`fsl --version` prints the driver version and the FSL revision it links. Put
both binaries in one directory on your `PATH`.

The launcher applies memory limits on Linux and CPU limits on Unix before it
starts a provider. CPU milliseconds round up to whole seconds. On macOS an
explicit `max_memory_bytes` setting is refused before the provider starts.

### Build from source

`rustup` installs the toolchain named in `rust-toolchain.toml` on first use.
The release profile needs more than 8 GB of memory; the `CARGO_*` overrides
below lower that:

```sh
git clone https://github.com/agent-ix/filament-driver
cd filament-driver
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --path fsl-cli --locked
CARGO_INCREMENTAL=0 CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_INCREMENTAL=false \
  CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
  cargo install --path filament-plugin-host --locked
```

## Usage

This source defines a function that returns true:

```
language "ix:native" edition "1-draft";
profile v = "filament.value.complete/v1";
function yes using v(): Boolean pure { true }
```

Save it as `yes.fsl`, then save this request as `yes.json`. Source labels are
logical names, independent of the file path:

```json
{"format":"native-run/1","request":{"models":[],"program":{"source":{"file":"yes.fsl","authority":"example","identity":"yes","document":"ExampleYes","formal_revision":1}},"call":{"function":"yes","arguments":[]}}}
```

Run the request:

```sh
fsl run yes.json
```

The command prints the result and exits with code 0:

```
run: success (exit 0) at stage execution
result: completed {"value":{"type":"boolean","value":true}}
```

## Commands

Source verbs take a source file:

| Verb | What it does |
| --- | --- |
| `parse` | Parse a source file and report its outcome. |
| `format` | Print the source in FSL's canonical layout. |
| `check` | Check a source file and report its diagnostics. |

`parse` and `format` take two source labels, an authority and an identity,
followed by the file path. The labels name the source in diagnostics and
outcome documents; the file path is its physical location:

```sh
fsl parse example yes yes.fsl
fsl format example yes yes.fsl
```

`check` takes the path alone or the two labels and the path. Pass each imported
model with `--model <identity>=<file>` and each library with
`--library <identity>=<file>`. `check --fences` checks the FSL fences in
Markdown artifacts; with `--output <file>` a successful check also writes the
checked package that `fsl run` reads as `program.inventory.package`.

Request verbs take a JSON request file, whose `format` member names its kind.
`inspect` takes a handoff directory:

| Verb | Input | What it does |
| --- | --- | --- |
| `compile` | `native-compile/1` | Check the program and build its checked package. |
| `run` | `native-run/1` | Call one function and print its outcome. |
| `export` | `native-run/1` with `export` | Export the named obligations in an export profile. |
| `analyze` | `native-analyze/1` or `--flow-report <file>` | Analyze a native request or a Quire flow report and print FSL's result. |
| `monitor` | `native-monitor/1` | Evaluate clauses over a stream of observation records. |
| `prove` | `native-prove/1` | Settle each requested item; return per-item settlements. |
| `replay` | `native-replay/1` | Replay a request over a checked package. |
| `generate` | `native-generate/1` | Generate code for items whose selected target has a linked generator; return typed per-item results for every item. |
| `inspect` | handoff directory | Verify a checked-package handoff. |

`fsl <verb> --example` prints a minimal request for `compile`, `run`,
`export`, `analyze`, `monitor` and `replay`. `fsl <verb> --help` shows the
options of one verb. Output is text by default; `--format json` selects the
outcome document.

`fsl analyze --flow-report report.json` runs a Quire `quire.flow-report/v1`
document through FSL's flow-analysis API. This mode uses FSL's native analyze
defaults and does not accept `--provider-config`, `--provider-limit` or
`--limit`.

`compile` writes a handoff directory for `inspect --handoff` when its request
has a `handoff` member. The member names a new directory, the package name and
the native join ceilings. This `compile.json` compiles `yes.fsl` and writes its
handoff to `handoff`:

```json
{"format":"native-compile/1","request":{"models":[],"program":{"source":{"file":"yes.fsl","authority":"example","identity":"yes","document":"ExampleYes","formal_revision":1}},"handoff":{"directory":"handoff","package_name":"yes","native_join":{"storage":1000000}}}}
```

```sh
fsl compile compile.json
fsl inspect --handoff handoff
```

`fsl run` defaults to the interpreter. Use `fsl run --engine jit request.json`
for a `native-run/1` source function call, including a call with requirements.
The same selection works with process providers. FSL checks the selected
function and its callees. Unsupported JIT entries and non-call routes exit 21
without retrying on the interpreter. This build also recognizes `--engine aot`
and refuses it before reading the request (exit 21).

JIT preparation accepts `--limit prepare.code_bytes=N`. Exhausting that limit
stops before evaluation (exit 22). Interpreter calls refuse the setting
(exit 20).
On Linux and macOS, SIGINT or SIGTERM during function execution cancels the
call and its requirement items. The CLI reports the FSL outcome after provider
cleanup. The lower-level Rust `filament_driver::execute` API remains
interpreter-only.

Every command ends with FSL's own exit code, passed through unchanged:

| Exit code | Meaning |
| --- | --- |
| 0 | success |
| 10 | violation or undefined |
| 11 | a finite observation window did not decide the result |
| 20 | refused |
| 21 | unsupported |
| 22 | incomplete or inconclusive |
| 30 | internal failure |

A provider configuration file names each provider's executable `path` and its
optional `arguments`:

```json
{"format":"filament.provider-config/v1","providers":[{"path":"./provider","arguments":["--mode","safe"]}]}
```

Pass it with `--provider-config <path>`; `fsl` reads no other provider
configuration. Invalid files are refused before execution. Relative paths
resolve from the file's directory.

## Language server

Install the standalone server from the workspace.

```sh
cargo install --path fsl-lsp --locked
```

Set your editor's language server command for `.fsl` files to `fsl-lsp` with
stdio transport. The server provides diagnostics, formatting, definition,
references and completion. It uses the editor's open text, including unsaved
changes, and uses UTF-16 unless the client negotiates another encoding.

When a document needs models or libraries, pass their identities and file URIs
in LSP `initializationOptions`. The keys are the documents that select those
inputs. This example supplies a library to `program.fsl`.

```json
{
  "file:///workspace/program.fsl": {
    "libraries": { "example/library": "file:///workspace/library.fsl" }
  }
}
```

The same map form applies to `models`. An open configured input uses its editor
text, and closing it restores disk intake. References include usages in the
requested document and optionally the checked declaration.

An `extensions` array can supply explicit definitions with `authority`,
`identity`, `file`, optional `dependsOn` authority-and-identity pairs, and
optional `capabilities`. An `integerDivision` object can name an FSL definition
with `authority` and `identity`. FSL admits the definitions for the request.

## Library

The `filament-driver` library crate exposes `drive`, which runs one request
through these stages:

1. Check and package the source with FSL, sharing one `Cancel` handle. The
   result is the `checked-package/v2` bytes and their identity.
2. Read those bytes back through Contract IR's reader.
3. Write one item to negotiate per checked requirement record in the package.
4. Convert every registered backend to the code generator's backend kind. An
   id with no kind refuses the run before any negotiation.
5. Negotiate with the backend providers, then route the items settled as
   supported.
6. Generate code for each routed item whose selected target has a linked
   generator, and return its settlements, claim map and any generated
   artifacts. A selected target without a generator settles as typed
   `unsupported` and emits no artifact; when the item is required, that same
   settlement also contributes an aggregate required-item gap.

The caller builds the registry of backends from provider manifests and passes
it in.

`execute` is the smaller entry point behind `fsl run`: it compiles one
source and calls one function on the selected engine, returning FSL's typed
outcome unchanged.

`analyze` runs FSL's native analysis and settles each item through the
driver's backend negotiation.

The library re-exports FSL's `ObjectEnvironment`, so a caller can build the
object environment for `execute` without depending on an FSL crate.

## Crates

The default build holds these crates:

| Crate | Role |
| --- | --- |
| `filament-driver` (root) | The library: `drive`, `execute`, `analyze`, limits and the cache interface. |
| `fsl-cli` | The `fsl` binary. Depends on the driver and the cache. |
| `fsl-lsp` | The standalone Language Server Protocol executable for FSL source. |
| `filament-plugin-host` | The `filament.plugin-wire/v1` process boundary for backend providers. |
| `filament-cache` | A content-addressed on-disk cache behind the driver's cache interface. |
| `fsl-test-provider` | A process provider used by the command-line tests. |

## Filament ecosystem

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/ecosystem-dark.svg">
  <img alt="The Filament repositories. The main chain runs from the standard, filament-specification, to the compiler, filament-spec-language, then filament-contract-ir, filament-contract-codegen and filament-contract-runtime. filament-spec-language also feeds filament-protocol, and filament-contract-ir feeds filament-analyze. filament-observation feeds filament-protocol and filament-mltl. Above the chain, filament-driver runs it, filament-integration tests it and filament-verification plans verification. Below it, shared libraries used throughout: filament-eval, filament-exact, filament-semantic-value, filament-walk, filament-canonical and filament-verification-contracts." src="docs/images/ecosystem-light.svg">
</picture>

filament-driver runs the main chain. Its `drive`, `execute` and `analyze`
entry points call the FSL command, analyze, package, replay and semantics crates from
[filament-spec-language](https://github.com/agent-ix/filament-spec-language),
all at one FSL revision. They also call
[filament-contract-codegen](https://github.com/agent-ix/filament-contract-codegen)
and the model crate of
[filament-contract-ir](https://github.com/agent-ix/filament-contract-ir).
The driver also depends on
[filament-contract-runtime](https://github.com/agent-ix/filament-contract-runtime),
[filament-eval](https://github.com/agent-ix/filament-eval),
[filament-observation](https://github.com/agent-ix/filament-observation),
[filament-semantic-value](https://github.com/agent-ix/filament-semantic-value),
[filament-canonical](https://github.com/agent-ix/filament-canonical) and
[filament-exact](https://github.com/agent-ix/filament-exact).

No FSL, IR or code-generator crate depends on the driver.

## Building and testing

```
make fmt-check   # formatting
make lint        # clippy, warnings are errors
make test        # cargo test
make deny        # license and source policy
make spec        # quire validate over spec/
make ci          # every gate above plus size-ratchet, examples-check and docs
```

`make cli-contracts FSL=/absolute/path/to/fsl` tests a prebuilt `fsl` through
real subprocesses; see [cli-contracts](cli-contracts/README.md).

`make build` uses the same profile as the source install. Requirements live in
[`spec/`](spec/spec.md).

For timing or a product comparison, use the benchmark profile. It keeps
opt-level 3, thin LTO, and one codegen unit. Include the build and the timing
command in the same centrally admitted job so both run on the same host.
Use the executable from that worker's Cargo target directory. This example
builds it and prints its version before any timed launch.

```sh
ix-build run --require-central -- sh -ec '
  cargo build --locked --profile benchmark -j 4 -p fsl-cli --bin fsl
  "${CARGO_TARGET_DIR:-target}/benchmark/fsl" --version
'
```

## Contributing

Contributions are welcome under the contributor license agreement. See
[CONTRIBUTING.md](CONTRIBUTING.md) and [CLA.md](CLA.md).

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
