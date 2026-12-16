---
id: TC-054
title: "Run an FSL language server session"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-032
    type: verifies
---
# TC-054: Run an FSL language server session

## Description

Verify FR-032-AC-1 through FR-032-AC-10 using the built language server and
the `fsl` CLI from the same dependency revision.

## Test Procedure

1. Start `fsl-lsp` with redirected stdin, stdout and stderr. Initialize it and
   check the negotiated synchronization, encoding and five authoring routes.
2. Open a file with text different from the disk copy. Exercise a syntax
   refusal and a semantic refusal. If the set fits the publication limit,
   compare its codes, messages and spans with actual `fsl check` outcomes for
   the same text and selected inputs and check that refusals use LSP `ERROR`.
   For an oversized set, check the empty publication for the checked root and
   version and the output refusal log. Fix the source with a versioned
   incremental edit before saving and verify that the new diagnostics clear
   the previous errors.
3. Format the current buffer and apply the returned edits in the test client.
   Compare the exact bytes with actual `fsl format` output. Check the
   already-formatted case and verify that requesting a format did not change
   the server's text before the client sends an edit.
4. Request a definition, references with and without the declaration, and a
   completion. Assert the checked location, authored uses, and completion
   spelling. Apply a qualified completion and assert the exact replacement
   text. Use Unicode text before checked tokens to distinguish byte and
   code-unit indices. Exercise UTF-16 by default and negotiated UTF-8 and
   UTF-32, including ranged edits over line endings and invalid boundaries.
   Use a deterministic work budget to refuse a batch of ranged edits before
   its next scan and verify that both prior text and version still apply. Check
   a same-version retry before any later update. In a separate session, send a
   later ranged change based on the refused edit and verify that it logs a
   refusal. Recover with full text and verify that a subsequent ranged edit
   applies against the replacement.
5. Send an unknown request, unopened-document request, bad parameters, and a
   complete frame containing invalid JSON. Check the exact codes and IDs and
   then complete a valid operation. Send positional arrays in place of LSP
   parameter objects and nested named structures. Verify that a malformed
   notification logs a warning without a reply or state change. Verify that
   an oversized result yields a
   compact error with the largest admitted ID, and a complete message followed
   by an invalid header is delivered before the terminal framing failure.
   Save with older content still on disk, then
   close and verify that diagnostics clear. Shut down, send exit, and verify
   a successful process exit even if the client pipe remains open.
6. Synchronize a worker result with a newer version and with a close/reopen
   that reuses a version. Verify that obsolete payloads never publish. Exercise
   queued cancellation, cancellation during FSL work, cancellation before
   output commit, and shutdown with work outstanding using deterministic
   synchronization. Verify that the worker receives cancellation, that a
   reused ID can complete independently of a previous worker result, and that
   an overlapping duplicate does not replace the original request.
7. Select the largest tracked FSL source fixture by byte length. Establish
   initial diagnostics, send one identified change and measure elapsed time
   until diagnostics for that version arrive. Record the fixture, size,
   selected inputs, build profile, platform and elapsed milliseconds.
8. Compare a dependency-owned diagnostic against `fsl check` with the same
   configured dependency. Open a different unsaved version of that dependency,
   then close it to restore the disk source without changing the root version.
   Verify that the root diagnostic set refreshes, a stale held result is
   discarded, and the dependency's own publication is independent. Open an
   unrelated file and verify that it is not supplied as an overlay.

## Expected Results

The live session produces the FSL answers for current editor text and reports
recoverable protocol errors without ending the session. Each cancelled request
settles once; stale payloads do not publish. The run records an observed
change-to-diagnostics time.
