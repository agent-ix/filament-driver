---
id: FR-034
title: "Ship fsl as the ix fsl module"
type: FR
relationships:
  - target: "ix://agent-ix/quire-cli/FR-054"
    type: depends_on
  - target: "ix://agent-ix/ix-module/FR-001"
    type: depends_on
---
# FR-034: Ship fsl as the ix fsl module

## Description

When a release is built, the release workflow SHALL package the released `fsl` as the
`ix` module `agent-ix/fsl`, one package for each platform, so that `ix fsl <arguments>`
runs that binary.

## Behavior

- `module/ix-module.toml` SHALL claim the `fsl` root with one passthrough route,
  so that `ix` passes every argument, stream and the exit status through.
  `ix fsl --help` shows the module's help, which is the rule of the host.
- `ix` starts the module with a fixed list of environment variables
  ([ix-cli FR-049](ix://agent-ix/ix-cli/FR-049)). A variable that the host does not
  pass on is therefore absent from `fsl` and from the programs that it starts.
- The platforms are those of the release: `linux/x86_64`, `linux/aarch64`,
  `macos/x86_64` and `macos/aarch64`.
- `make module-package VERSION=<X.Y.Z>` SHALL write each package and
  `ix-index.json` with the `ix-module-release` tool of quire-cli at a full commit,
  so that one package format and one digest exist. It SHALL stop when no version is
  given.
- Each package SHALL hold `fsl-plugin-launch` beside `fsl`, because `fsl` starts the
  launcher from its own directory.
- The release workflow SHALL take both programs from the archives that it built and
  tested, so that the module and the standalone release hold the same bytes. It
  publishes the packages and their index with the archives, under one checksum file.
- `fsl` has no command that replaces its own program. `ix` updates the module
  copy, and the standalone copy is updated as before.

## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-034-AC-1 | The checked-in manifest parses as a module manifest, claims `fsl` with one passthrough route to `bin/fsl` at the root, and names the four platforms. | Test |
| FR-034-AC-2 | `make module-package` installs `ix-module-release` at a full commit and runs `package` with one binary for each platform of the manifest, and no other. It stops when no version is given. | Test |
| FR-034-AC-3 | The release workflow packages the module from the uploaded archives with the packaged version, and `publish` waits for it and lists the packages and the index in `SHA256SUMS.txt`. | Test |
| FR-034-AC-4 | `ix fsl <arguments>` and `fsl <arguments>` give the same streams and exit status, except for a help flag before any subcommand and a variable that the host does not pass on. | Demonstration |

## Dependencies

- quire-cli FR-054 is the release tool, its package and its index.
- ix-module FR-001 is the manifest contract.
- [FR-006](./FR-006-host-provider-plugins.md) hosts the plugins that the launcher starts.
