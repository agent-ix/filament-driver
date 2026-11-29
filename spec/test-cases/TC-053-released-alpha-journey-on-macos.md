---
id: TC-053
title: "Run the released alpha journey on macOS from an explicit archive"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-030
    type: verifies
---
# TC-053: Run the released alpha journey on macOS from an explicit archive

## Description

Verify the installed macOS candidate archive and the install and write-a-model
assertions from the pinned alpha consumer documents. Scope: FR-030-AC-1 through
FR-030-AC-5.

## Test Procedure

1. Run focused `alpha_journey_gate` filters for the explicit archive option,
   required archive members, full-SHA validation and exact two-line version
   output. The option filter must fail before the route is implemented.
2. On Darwin arm64, run `make alpha-journey-gate` with
   `FSL_RELEASE_ARCHIVE=/private/tmp/qsl3278-candidate/fsl-v0.2.0-current-main-aarch64-apple-darwin.tar.gz`
   and `FSL_EXPECTED_REVISION=754627bdbc664a8544d0f4423dc67e53babb1619`, docs checkout at
   `e97efc3b6131c745b099432b333b854b6f9d8569`, and examples checkout at
   `f9fa95608c9b436dfb384d8a8ffe0c6f35f1c04c`. The artifact is built from the
   driver main commit containing this change, with its committed FSL pin
   `754627bdbc664a8544d0f4423dc67e53babb1619` and Codegen pin
   `6a9e696125c301e040856b30de7f7e2dc9006d30`. Candidate provenance is the
   driver main commit and those dependency pins. Use this locally packaged archive, not
   the older run `45730219927` artifact from driver source
   `6fc77e8d37b7adb56c77efee4b6442a9f0fd0029`, nor a published-release
   fallback. No workflow run or release publication is involved in this local
   candidate build. The archive was built with the release workflow's commands:

   ```text
   cargo build --locked --profile dist -p fsl-cli --bin fsl
   cargo build --locked --profile dist -p filament-plugin-host --bin fsl-plugin-launch
   ```

   The embedded FSL source is `754627bdbc664a8544d0f4423dc67e53babb1619`.
3. Capture the installed binary's version, install test, generated model,
   successful compile and misspelled-field refusal output and exit status.
4. Confirm that the ordinary Docker route still performs its existing Linux
   released-binary checks and that no CI workflow was added or changed.

## Expected Results

- The focused filters cover the explicit archive option, require both
  executable archive members, refuse missing or non-hex/full-length expected
  revisions, and compare every expected version line exactly.
- The local journey refuses a malformed archive or a host outside macOS on
  Apple silicon before reporting success.
- On the Mac, install and write-a-model assertions pass against the explicit
  candidate archive. The tutorial-generated model matches the checked-in
  model, compiles, and the misspelled-field case exits 20 with the documented
  missing-field diagnostic and span.
- The run records the driver main commit, both consumer commits, the candidate
  archive path, and expected FSL revision
  `754627bdbc664a8544d0f4423dc67e53babb1619`. No checksum verification is
  claimed unless the candidate supplies a checksum manifest.
- The existing Docker route retains its Linux/GLIBC checks; no workflow files
  change.
