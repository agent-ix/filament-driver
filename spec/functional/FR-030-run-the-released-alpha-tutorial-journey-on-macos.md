---
id: FR-030
title: "Run the released alpha tutorial journey on macOS"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/FR-021
    type: references
---
# FR-030: Run the released alpha tutorial journey on macOS

## Description

The alpha release candidate must be exercised through the documented install
route and write-a-model tutorial on the supported Apple Silicon Mac host. The
journey uses an explicitly supplied candidate archive, so it never substitutes
the latest published release for the candidate under test. The existing Docker
journey remains available for its Linux checks; this requirement adds a local
Darwin execution route and does not add a CI workflow or job.

## Inputs

- The explicit local archive
  `/private/tmp/qsl3278-candidate/fsl-v0.2.0-current-main-aarch64-apple-darwin.tar.gz`,
  packaged from the driver main commit containing this change, using the
  release workflow's build commands and the committed FSL and Codegen pins. It
  is not a published or workflow-run artifact.
- The earlier workflow run `45730219927` produced a different archive from
  driver source `6fc77e8d37b7adb56c77efee4b6442a9f0fd0029`; that stale archive
  is not used by this acceptance run.
- The expected FSL revision `754627bdbc664a8544d0f4423dc67e53babb1619`,
  supplied as a full 40-character hexadecimal value on the gate command line.
- The filament-docs consumer at commit
  `e97efc3b6131c745b099432b333b854b6f9d8569`.
- The filament-examples consumer at commit
  `f9fa95608c9b436dfb384d8a8ffe0c6f35f1c04c`.
- A Darwin arm64 host with the documented prerequisites for the install and
  write-a-model journey.

## Behavior

- **FR-030-AC-1:** Given the explicit candidate archive and expected FSL
  revision, the gate shall inspect
  and install its `fsl` and `fsl-plugin-launch` executables in a temporary
  home/bin directory using the install steps documented in
  `src/content/docs/fsl/guides/set-up-your-environment.md` and
  `install-test/steps.md`. It shall not fetch or substitute a published
  `latest` artifact.
- **FR-030-AC-2:** The expected FSL revision shall be a full 40-character
  hexadecimal SHA supplied explicitly with the archive route. The installed
  candidate's `fsl --version` stdout shall be exactly two lines: `0.2.0` and
  `FSL revision: <the supplied SHA>`, with no wildcard or prefix matching,
  empty stderr and exit status zero.
- **FR-030-AC-3:** The gate shall execute the write-a-model tutorial from the
  pinned examples checkout, preserve its generated-model comparison, and
  require the generated library model to compile successfully.
- **FR-030-AC-4:** The gate shall preserve the tutorial's misspelled-field
  refusal check: compilation exits 20 and reports `missing_declaration`, the
  missing name and source span `301..310` at the documented diagnostic locus.
- **FR-030-AC-5:** The Darwin route shall reject a non-Darwin host or an archive
  without both expected executables before reporting journey success. The
  existing Docker released-binary route shall retain its Linux/GLIBC checks.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-030-AC-1 | Given the explicit candidate archive, the gate installs both expected executables from the documented install steps and does not fetch a published `latest` artifact. | Test (TC-053) |
| FR-030-AC-2 | The installed candidate's `fsl --version` exits 0, writes exactly `0.2.0` and `FSL revision: <the explicitly supplied full 40-character SHA>` on separate stdout lines, and writes nothing to stderr. The revision comparison is exact. | Test (TC-053) |
| FR-030-AC-3 | The write-a-model journey compares the generated library model with the checked-in model and compiles the generated model successfully. | Test (TC-053) |
| FR-030-AC-4 | The misspelled-field case exits 20 and reports `missing_declaration`, the missing name and diagnostic span `301..310`. | Test (TC-053) |
| FR-030-AC-5 | A non-Darwin host or archive missing either executable refuses before journey success; the existing Docker route retains Linux/GLIBC checks. | Test (TC-053), Inspection |

## Dependencies

- [FR-021](FR-021-gate-the-driver-on-the-examples-suite.md) defines the
  existing examples gate whose Docker journey remains supported.
- The pinned filament-docs and filament-examples commits supply the install
  instructions and tutorial assertions exercised by TC-053.
