---
id: FR-032
title: "Serve FSL authoring over standard I/O"
type: FR
---
# FR-032: Serve FSL authoring over standard I/O

## Description

An editor can launch the standalone `fsl-lsp` program and receive FSL answers
for the current contents of its open documents. The program uses the Language
Server Protocol (LSP) over standard input and output. FSL supplies the source
diagnostics, formatted text, checked bindings, and completion candidates.

## Behavior

- The program uses a shared protocol codec and writes only protocol frames to
  stdout. LSP parameters and nested named structures use JSON objects. It
  reports invalid known notifications without changing document state or
  replying with a JSON-RPC response. Unrecoverable framing errors end
  the connection with a transport failure after the program delivers any
  preceding complete frames. An oversized result produces a compact error
  carrying the original admitted request ID.
- The server applies sequential content changes atomically and advances the
  version only after accepting the whole change. It refuses batches that exceed
  its cumulative edit work budget and preserves the preceding text and version.
  A refused ranged change can retry at its version until a later update arrives.
  After a later update arrives, the server needs a leading full-text replacement
  at or beyond the latest refused version, or a close and reopen, before applying
  ranges again.
  Save uses the open text.
  Close removes that text and clears diagnostics. Reopening a URI creates a
  distinct snapshot even if the client reuses its version number.
- The server includes the exact checked version with each diagnostic
  publication and clears earlier diagnostics when FSL returns an empty set.
  FSL refusal diagnostics carry a code, message and locus. The server projects
  those refusals with LSP severity `ERROR`. If the diagnostic set exceeds the
  output limit, the server clears the checked root's diagnostics for that
  version and logs the output refusal.
  Each checked root owns its complete publication. A foreign locus is
  retained without overwriting diagnostics from an independent check of that
  foreign document. Accepted changes in the availability or content of an
  explicitly configured overlay invalidate the dependent roots' snapshots.
- Formatting previews preserve the buffer until the client sends a change.
  An already formatted buffer produces an empty edit list.
- Definition and reference locations use the sources that own the checked
  spans. References include the declaration only when requested. Completion
  uses the spellings and replacement loci FSL supplies.
- The server uses UTF-16 by default and supports negotiation of UTF-8,
  UTF-16, or UTF-32. It refuses ranges that split a Unicode scalar.
- The server stops queued requests before invoking FSL and signals the
  original FSL cancellation handle for running work. Cancellation produces
  exactly one terminal response for the request instance. Shutdown settles
  admitted requests before returning. No late result from a completed request
  instance can settle another request that uses the same protocol ID.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-032-AC-1 | The standalone `fsl-lsp` binary completes a standard LSP session over stdio. | Test |
| FR-032-AC-2 | Open, change, save and close leave the indicated client snapshot current. An edit batch refused for exceeding the work budget preserves the preceding text and version. A same-version retry can restore synchronization before a later update arrives. Once a later update arrives, ranges require a full-text replacement or reopen. | Test |
| FR-032-AC-3 | A versioned diagnostic set admitted for publication matches the codes, messages and spans from `fsl check` on the same text and selected inputs, with FSL refusals projected as LSP `ERROR`. A set exceeding the output limit produces an empty diagnostic publication for the checked root and version and a log message. | Test |
| FR-032-AC-4 | Applying the LSP formatting edits yields the exact `fsl format` bytes for the same input. | Test |
| FR-032-AC-5 | Definition, references and completion project the matching revision-bound checked FSL answer. | Test |
| FR-032-AC-6 | Source positions and ranges match the negotiated encoding for the exact text, including non-ASCII source and line endings. | Test |
| FR-032-AC-7 | A cancelled request settles once with `RequestCanceled` after the server prevents queued work or signals the active FSL operation. | Test |
| FR-032-AC-8 | The acceptance run records change-to-diagnostics elapsed time on the largest tracked FSL source fixture and applies no threshold. | Measurement |
| FR-032-AC-9 | A complete malformed message, unknown request, or request for an unopened file produces a recoverable protocol error. | Test |
| FR-032-AC-10 | An answer for a superseded snapshot is inapplicable after a newer version or close, including close and reopen with a reused client version. | Test |

## Dependencies

- [Language Server Protocol 3.17](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/)
- FSL's revision-bound authoring and CLI-equivalent diagnostic and formatting operations.
