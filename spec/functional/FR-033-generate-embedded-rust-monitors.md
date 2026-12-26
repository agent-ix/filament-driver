---
id: FR-033
title: "Generate embedded Rust monitors"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/US-001
    type: implements
  - target: ix://agent-ix/filament-driver/FR-002
    type: references
  - target: ix://agent-ix/filament-specification/FR-834
    type: depends_on
  - target: ix://agent-ix/filament-specification/FR-331
    type: depends_on
---
# FR-033: Generate embedded Rust monitors

## Description

An embedded caller can compile a supported checked clause into its firmware
and observe each record without a host runtime. The Driver serves the
`runtime-monitor` target through its built-in generator and uses FSL's
existing item settlement and artifact publication.

## Inputs

- A `native-generate/1` request with a `runtime-monitor` item selecting a named
  clause from either an admitted source or a checked-package handoff.
- An optional `--output <directory>` for the generated artifacts.

## Outputs

- A generated item with producer `runtime-monitor` and one FR-331 artifact of
  kind `runtime-monitor`, containing a dependency-free Rust module and source
  map for the selected checked clause occurrence. FR-834 defines the module's
  interface, fields and provenance constant.
- An item refusal or unsupported settlement with no artifact when the selection
  or construct is inadmissible.

## Behavior

- The Driver SHALL select the built-in generator for `runtime-monitor` items
  before proof-backend candidate computation. Explicit `backend` on such an
  item is an item-local refusal at its `backend` member. Other items use their
  ordinary generation paths and retain their request positions.
- The generator SHALL use the selected occurrence, temporal profile, record
  fields and predicate from the admitted checked package. It SHALL construct
  Rust tokens for the FR-834 fragment and publish them using FSL's generation
  lifecycle. It SHALL compute the module digest over the exact canonical
  checked-package bytes from the selected route.
- The module SHALL validate the field bounds before consuming a position.
  It SHALL return a breach at every false accepted position. It SHALL refuse
  to generate arithmetic that can exceed the supported `i128` range.
- For a checked clause outside the fragment, the item SHALL settle
  `unsupported` with the unsupported construct and checked locus. A failed
  item publishes no artifacts and does not suppress artifacts of its siblings.

## Acceptance Criteria

| ID | Criteria | Verification |
|----|----------|--------------|
| FR-033-AC-1 | With zero or multiple eligible proof backends, a supported runtime-monitor clause generates one module and source map. An explicit backend refuses only its item. A proof or AOT sibling still uses ordinary candidate selection. | Test |
| FR-033-AC-2 | Two source requests and an equivalent checked-package handoff produce identical module bytes and source maps with the exact checked-package digest. CLI `--output` writes those bytes. The module compiles with warnings denied in a host and `thumbv7em-none-eabi` `no_std` crate. | Test |
| FR-033-AC-3 | Boolean, bounded integer and enum readings preserve the checked predicate results, including consecutive breaches, endpoint values and position preservation on refusal. | Test |
| FR-033-AC-4 | Unsupported operators, windows, profiles, activation, captures, helpers, model-object subjects and possible arithmetic overflow each produce a reason naming the unsupported construct and write no artifact. A supported sibling still generates. | Test |

## Dependencies

- FSpec FR-834 owns generation request selection and the module contract.
- FSpec FR-331 owns source-map and artifact encoding.
