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
   refusal and a semantic refusal. Compare projected diagnostics with actual
   `fsl check` outcomes for the same text and selected inputs. Fix the source
   with a versioned incremental edit before saving and verify that the new
   diagnostics clear the previous errors.
3. Format the current buffer and apply the returned edits in the test client.
   Compare the exact bytes with actual `fsl format` output. Check the
   already-formatted case and verify that requesting a format did not change
   the server's text before the client sends an edit.
4. Request a definition, references with and without the declaration, and a
   completion. Assert the checked location, authored uses, and completion
   spelling. Use Unicode text before checked tokens to distinguish byte and
   code-unit indices. Exercise UTF-16 by default and negotiated UTF-8 and
   UTF-32, including ranged edits over line endings and invalid boundaries.
5. Send an unknown request, unopened-document request, bad parameters, and a
   complete frame containing invalid JSON. Check the returned errors and then
   complete a valid operation. Save with older content still on disk, then
   close and verify that diagnostics clear. Shut down, send exit, and verify
   a successful process exit even if the client pipe remains open.
6. Synchronize a worker result with a newer version and with a close/reopen
   that reuses a version. Verify that obsolete payloads never publish. Exercise
   queued cancellation and cancellation during FSL work with deterministic
   synchronization. Verify that the worker receives the cancellation and that
   a later request completes.
7. Select the largest tracked FSL source fixture by byte length. Establish
   initial diagnostics, send one identified change and measure elapsed time
   until diagnostics for that version arrive. Record the fixture, size,
   selected inputs, build profile, platform and elapsed milliseconds.

## Expected Results

The live session produces the FSL answers for current editor text and reports
recoverable protocol errors without ending the session. Each cancelled request
settles once; stale payloads do not publish. The run records an observed
change-to-diagnostics time.
