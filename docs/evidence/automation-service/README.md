# Continuous authenticated service evidence

Base `d5128ff`, 2026-11-29. The implementation and operating contract are in
[`AUTOMATION_SERVICE.md`](../../AUTOMATION_SERVICE.md). This is a local integration
result, not production qualification or a sustained-performance measurement.

The debug and release process fixtures start the actual engine, control client,
reference WebSocket, both outcome WebSockets, authenticated CLOB peer and two
receipt/balance providers. All credentials are public test data or synthetic
canaries; every connection is numeric loopback. A separately running pinned
`polymarket-client==0.20.1` verifies every actual dynamic order signature/envelope
offline. The CLOB peer independently verifies HMAC authentication.

Both runs demonstrate eight signed maker placements over pause, disconnect,
reconnect and SIGKILL/restart, with no duplicate signed identity. During clock
qualification the fixture deliberately disconnects a book; neither planned
order crosses Prepared. A later disconnect cancels live work. DELETE acknowledgements
alone leave the literal combined reservation of 816,384 micros intact; subsequent
exact-order GET evidence releases it. Restart queries sent orders, stays paused,
does not resend, and requires explicit resume before new placements.

The final pair is discovered through the continuous trade scanner and booked
through two independent receipt providers without manual settle commands. Four
receipt allocations consume 800,000 purchase micros plus 4,000 cash-fee micros,
leaving 9,196,000 cash and 1,000,000 shares in each outcome. Public book/trade
messages never produce account money. Removing all credential files still permits
exact offline policy resimulation; an older reader refuses the new source records
without changing the journal, and reference-secret canaries are absent.

Compatibility checks preserve six paired-paper scenarios and twelve old-prefix /
new-continuation reader checks. The old and new execution readers also agree on
account formats 1–5. Unstreamed authenticated strategy histories also retain
identical recovery and policy resimulation in the prior `d5128ff` reader; the
release recorded-input fixture passes all three SIGKILL boundaries. The existing
paired streaming process test still exercises
reference authentication, exact decimals, reconnect, control and offline replay.
`validation.json` records build/test commands, outputs, binary hashes and the
source patch fingerprint. Test counts there are occurrences, not unique tests.

## Preliminary failure retained

One additional run of the older, sequential recorded-input **debug** crash fixture
observed a DELETE after its first POST, while that fixture expected a second POST.
The failed output is retained as `recorded-cli-preliminary-failure.log`. A separate
timing-instrumented diagnostic of the same binary completed all three crash points
and retained its output in `recorded-cli-diagnostic.log/json`. The timing-sensitive
failure was not conclusively isolated; this profile is **not counted as reliably
green**. No freshness gate was relaxed and no retry was hidden. The continuous
service fixtures above supply ongoing inputs and pass in both build profiles.

Remaining work includes this intermittent CLI fixture, continuous live market
registration/rollover, authenticated retirement beyond 512 resident orders,
parameter deployment, full revival/quarantine, calibration, long runs, Linux,
and the plan's remaining release requirements. V3 automatic budget FOK remains
held under the existing share-limit profile. Production placement remains held.
