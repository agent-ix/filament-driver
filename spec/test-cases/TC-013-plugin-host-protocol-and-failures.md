---
id: TC-013
title: "Dispatch process-provider results through the driver"
type: TC
relationships:
  - target: ix://agent-ix/filament-driver/FR-006
    type: verifies
  - target: ix://agent-ix/filament-driver/FR-005
    type: verifies
---
# TC-013: Dispatch process-provider results through the driver

## Description

Verify that the driver passes negotiated process-provider work through its
process-provider seam and returns typed provider results through its proof
path; TC-028 verifies the configured `fsl-cli` composition with
`filament-plugin-host`. Native value proof and assignment replay are covered;
declines, failed-body diagnostics and refused plugin claims remain held on
QSL-4138's external-provider settlement input.

Scope: FR-005-AC-7, FR-005-AC-10 through FR-005-AC-19, FR-006-AC-1 through FR-006-AC-2,
and FR-006-AC-5 through FR-006-AC-23.

## Test Procedure

1. Build an emitted package and retain one lossless FR-331 manifest DTO in the
   driver's registry record for every linked and process candidate. Have the
   driver compose the full registered-candidate snapshot. For each constructed
   request item, serialize request index, claim locus, kind, extent/bounds and
   candidate set from the corresponding retained FSL
   `RequirementItem`/`CandidateOutcome`, using the same request data used to
   build typed CG negotiation; take the selected backend from CG's routed
   output. Supply the snapshot and constructed request data with the package,
   its package identity and the run limit set's `deadline_ms`
   to the adapter serialization check. Verify that value is the
   `--provider-limit deadline_ms` value unchanged, or FSL FR-287's default
   when the option is absent, and never read from the configuration document
   or a provider's registration. The selected-provider production composition test exercises the
   Process seam and retains its typed result in `CommandResult`; the production
   binary tests separately cover duplicate-identity refusal and active-session
   signal cleanup. These checks do not claim FSL terminal settlement for the
   provider result. Temporal subject proof bounds remain sourced as specified
   in FR-006.
2. Have the `fsl-cli` adapter serialize the request through the typed FR-331
   adapter. Verify `package`
   contains the emitted package's RFC 8785 bytes as unpadded base64url,
   the request carries no `package_id`, the `fsl-cli`
   adapter serializes the supplied manifest snapshot without reconstructing
   it or adding members, and `deadline_ms` equals the run limit set's
   `deadline_ms`. Verify bounds appear only at
   `items[].extent.bounds` and
   `items[].temporal.subject.proof_bounds`, with no request-level `domains` or
   `limits` member. FSpec TC-271 owns the CG negotiation checks for FSpec
   FR-290-AC-13. Do not claim a serialized proof-bound
   `kind` until QSL-654 emitter support lands.
3. Start the explicit fixture executable. Have the `fsl-cli` adapter decode
   its FR-331 hello DTO without discarding optional fields. Pass its identity,
   advertised labels and domain labels through one FSL descriptor admission
   with caller-supplied `Process` origin, then return the admitted descriptor
   and lossless FR-331 DTO to the driver. Register the descriptor with the one
   FSL registry owned by the driver's `AdmittedRegistry`, without a second
   admission. Retain one lossless `ProviderManifest` carrier for each
   registered candidate. Convert the process hello DTO losslessly into that
   carrier; populate linked-provider carriers from their FR-331 manifests and
   do not synthesize absent optional members. An absent or unknown kind/mode
   reaches FSL and remains its typed `invalid_capability` refusal. Have the
   `fsl-cli` host hello admitter pass domain labels to FSL and verify it returns
   `invalid_capability` with cause `invalid-domains`;
   the driver does not validate domains or construct that refusal. Verify
   descriptor identity, advertised pairs and supplied origin are passed to CG
   unchanged (FR-005-AC-5). Verify the driver passes the projected descriptor
   to CG's `BackendKind::from_descriptor`; CG constructs `BackendKind::Process`
   from the supplied origin. TC-012 covers this conversion. The driver does not
   construct that kind or infer it from backend identity.

4. Use each of the 13 Kani result rows in FSpec FR-331-AC-20's Kani results
   table as a conversion case. For each row, compare the typed result fields
   with the current FSL terminal contract and exercise a terminal only where
   that contract supplies one. Keep a plugin counterexample in the shared
   carrier as a non-terminal candidate until FSL S6a replay reproduces it.
   Do not create a terminal for that candidate before replay. Use FSL's
   delivered trusted proof-basis terminal for a plugin `proved`; do not
   fabricate Kani check counts.
5. Have the plugin claim `replay-parity`, `replay-refused` and
   `kani_vacuous_proof`. Per ADR-029 PL-7, verify each affected item is failed,
   with FSL's separate `invalid_result`/`unknown-cause` diagnostic and no
   invented transport-failure cause. Also refuse the unknown hyphenated
   vacuity spelling. The plugin cannot supply FSL's replay disagreement
   payload or replay result. Execution is held on QSL-4138's external-provider
   settlement input, not on the delivered QSL-655 reader.
6. Send a valid plugin response with a `declined` result and a typed code.
   Verify that the `fsl-cli` adapter preserves the decoded result and that
   the driver's shared settlement path preserves the code in FSL
   `TerminalValue::Declined { code }`. Send a valid response whose result has
   no current FSL terminal mapping; verify it remains typed and unmapped.
   Typed carrier retention is tested independently; end-to-end decline and
   unmapped-result settlement remain held on QSL-4138.
7. Retired: the package-id mismatch case no longer exists.
8. Retired with step 7.
9. Verify the driver's shared settlement path maps each failed routed item to
   FSL `TerminalValue::Failed`.
10. Verify the shared settlement path carries the typed diagnostic separately
    in FSL `OutcomeDiagnostic`.
11. Verify settlement of the failed process-provider response leaves
    unrelated provider results unchanged.
12. Repeat with a non-canonical spelling of the package. Verify the FR-331
    response marks every routed item failed with code `invalid_runtime_input`
    and cause `invalid-value`.
13. Verify the `fsl-cli` adapter preserves every routed item identity and the
    typed diagnostic from the non-canonical-package response.
14. Verify the driver's shared settlement path maps each failed routed item to
    FSL `TerminalValue::Failed` and carries the diagnostic separately in FSL
    `OutcomeDiagnostic`.
15. Verify settlement leaves unrelated provider results unchanged. A free-form
    diagnostic message or detail never selects a FSL terminal.
16. Verify PL-7 transport failures are handled by the driver's typed transport
    failure mapping and are not misreported as plugin request-body refusals.

The separate host implementation's PL-1 through PL-7 conformance is verified
by [TC-023](./TC-023-plugin-session-and-admission.md) through
[TC-026](./TC-026-plugin-resource-bounds-and-cleanup.md). The driver uses
CG IR-629's landed origin-aware descriptor conversion. Production process-provider
dispatch and typed-result retention are exercised by the configured composition;
decline and diagnostic settlement remains held on QSL-4138. The current
`RoutedItemOutput` does not carry every FR-331 request item field or deadline. The
adapter's request index, claim locus, kind, extent/bounds and candidate set
come from the corresponding retained FSL `RequirementItem`/`CandidateOutcome`,
using the same request data used to build typed CG negotiation; the selected
backend comes from CG's routed output. The configured composition integrates those sources with the request deadline. Temporal subject
proof bounds remain a projection gap as stated in FR-006. FR-331
specifies the proof-bound `kind`; QSL-654 owns the pending FSL emitter support
for writing it. The test must not synthesize FSL-owned item fields from
unrelated provider evidence.

Test locations: `src/registry.rs`, `fsl-cli/src/backend_provider.rs` and
`fsl-cli/src/process_provider.rs` cover retained admission/request/result
carriers. `fsl-cli/tests/frontend_cli.rs` exercises native trusted proof,
reproduced and non-reproduced candidates, and later-provider failure cleanup.
`fsl-cli/tests/binary_process.rs` covers production dispatch, strict config,
duplicate identity and active-request signal cleanup. The decline, failed-body
and forbidden-cause regressions are failing evidence for QSL-4138, not passing
terminal-settlement claims. FR-006's table distinguishes carrier coverage
from complete settlement.

## Expected Results

- Request fields are serialized by the `fsl-cli` adapter from their named
  owners: `package` from
  the `EmittedPackage`; `manifest` from the driver's registered-candidate
  records; `deadline_ms` unchanged from the run limit set; each
  item's request index, claim locus, kind, extent/bounds and candidate set from
  the corresponding retained FSL `RequirementItem`/`CandidateOutcome`, using
  the same request data used to build typed CG negotiation; and its selected
  backend from CG's routed output.
- The driver composes the manifest snapshot from one retained DTO in each
  registered-candidate record; the adapter does not reconstruct or add
  members.
- The test fixture supplies all-items-failed responses for non-canonical
  package spelling. The package-id mismatch case is retired. The `fsl-cli`
  adapter decodes those
  responses; the driver's shared settlement path maps them to FSL `Failed`
  terminals and attaches typed FR-272 diagnostics separately. It does not
  claim FSL read the request body.
- The planned conversion matrix enumerates the 13 Kani rows in FSpec
  FR-331-AC-20's Kani result table, not the larger vectors file. Replay-only
  plugin claims become failed items with the owner's separate diagnostic per
  ADR-029 PL-7, held on QSL-4138's public integration. Counterexamples remain
  non-terminal candidates until replay, and plugin `proved` uses FSL's trusted
  basis without fabricated Kani `success_checks`. Kani terminal mapping
  remains CG-owned.
