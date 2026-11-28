# Shared maker instruction validation

This change starts from `69fbaf2`. The [validation manifest](validation.json)
records the source patch, toolchain, commands, binary identities and check
results. All HTTP/WebSocket peers and credentials here are synthetic local
fixtures. No venue order or wallet transaction was sent.

## Request and recovery boundary

The [debug](process-debug.json), [release](process-release.json) and
[session signing](process-debug-session.json) reports exercise the actual
authenticated CLI. Each request's signed order fields/signature must equal the existing
independent V3 SDK vector, with the outer `postOnly` instruction specified by
the public protocol. The Python peer independently verifies the HMAC over the
exact body, then flips just that flag while retaining the timestamp and confirms
the authentication value changes. Rust tests separately confirm that the
EIP-712 order hash and wallet signature remain unchanged.

The same 5-share BUY at .44 has a 2.20 cash reservation. A crossed maker request
is rejected by the peer; the ordinary request can take 5 shares. This is a
synthetic execution-policy comparison, not evidence of live acceptance or real
fills. A 400 reply followed by missing lookups remains UnknownHeld with the
2.20 reservation. A deliberately lost success reply is recovered by GET alone.
SIGKILL after Prepared commit occurs before any POST; recovery never sends it.
No test translates missing venue evidence into free cash. The existing FSM
retains Ack after a zero-fill LIVE lookup; adoption from Unknown becomes Live.

The old executable creates the false/default prefix and both readers report the
same account. New true records use `private=2`; the retained old reader refuses
them with `Open(Io(InvalidData))`. New readers also refuse mismatched input and
receipt flags, while the journal rejects duplicate intent/hash after reopen.
The durable data contains neither credential nor signature fixture canaries.

The [V3 BUY/SELL smoke](buy-sell-release-owner.json) carries post-only through signed request,
synthetic finalized execution accounting and keyless replay. Its 10.46 final
cash, zero shares and .04 fees are predetermined fixture amounts, not strategy
profitability. The response-commit kill variant verifies recovery after a
received reply was committed but before its observation was applied.

## Paper and outbound checks

Shared construction rejects FAK/FOK plus post-only for both sides. Typed matcher,
manual paper and paired maker tests move the book before arrival: makers are
refused without a fill, while ordinary orders may execute. The paired test uses
the existing 250 ms strategy latency; manual paper tests its configurable delay.
Before socket creation, all six mismatches between body, receipt and expected
flag are refused for owner and session signing, in addition to the existing
signature, identity, amount, STOP and request-digest mutations.

All [six prior paired scenario reports](paired-regression.json) remain identical
except executable hash. [Manual paper](manual-paper-release.json) and
[continuous paired service](stream-release.json) also pass their release checks.
The production dependency graph remains unchanged; there
is no new thread, queue, watcher, credential path, dependency or unsafe block.

## Scope

This establishes a shared order instruction, not a shared automatic live owner.
Paired execution still has a separate multiasset account/order lifecycle, and
live submission remains behind the existing production hold. Definitive reject
evidence and safe risk release are not inferred from post-only alone. Linux,
real fill calibration, sustained entitled feeds and standalone release artifacts
remain unqualified. The [design and reproduction commands](../../POST_ONLY_EXECUTION.md)
describe the boundary; the manifest lists skipped stress suites explicitly.
