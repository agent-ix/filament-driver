---
type: reference
---
# Monitor contracts

The monitor cases exercise an explicitly selected public FSL binary with
original source programs, request files and JSON Lines observations. They check
ordered status changes, final summaries, trace semantics and process behavior.

Run the monitor group from the repository root with the matching authoritative
transport helper:

```sh
FSL=/absolute/path/to/fsl \
FSL_TEST_PROVIDER=/absolute/path/to/fsl-test-provider \
CARGO_TARGET_DIR="$PWD/target" \
  cargo test --locked --manifest-path cli-contracts/Cargo.toml \
  --test monitor monitor_cases:: -- --test-threads=1
```

The cases cover finite, fixed-sample progressed and timestamped streams;
complete and incomplete progress; real success and violation; pending finite
prefixes; empty traces; malformed records; text and canonical JSON Lines;
request, source and filesystem refusals; argument forms; and provider options.
They distinguish physical record indices, observation positions, formula
origins and settlement horizons. A later safe observation cannot reverse a
settled violation.

Staged stdin holds the stream open until an actual deciding event appears.
The process must flush that event before receiving later observations or EOF.
The same bounded capture lifecycle checks interruption while stdin is open:
SIGTERM and SIGINT must each produce a final incomplete outcome and exit 22.

The transport helper supplies only provider-protocol responses. Its reported
proof is explicitly trusted, without a core certificate. Temporal verdicts come
from FSL's evaluation of the original observations. Provider routing checks the
actual item and deadline received by the helper; clauses alone send no item.
An unregistered backend refuses only its item while the full trace streams.
An inconclusive provider result loses to a native violation and prevents an
all-successful trace from producing a successful process exit. Duplicate
provider identities refuse before observation events or settle requests.

The machine checks validate complete records and their semantic fields. For an
unregistered backend the case asserts the typed item diagnostic
`invalid_capability` with cause `unknown-backend`, the refusal category, the
backend identity, the complete stream and exit 20.
