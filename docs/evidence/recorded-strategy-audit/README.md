# Recorded-input audit milestone

2026-11-29; base `cd7e8be`. The new audit exports the **actual sequential policy
inputs** from the existing owner and verifies its decisions, executions and state
against the journal. The Python comparison uses those same pre-states. This is
conditional conformance, not a second independently evolving Python runtime.
Design and commands: [recorded audit](../../RECORDED_STRATEGY_AUDIT.md).

## Real input result: qualification rejected

Read-only access to the user's existing recorder found historical public HTTP
books and reference SQLite rows. No server code, configuration, credentials,
service or trading state was changed. The selected development diagnostic is
BTC/ETH five-minute markets **2026-11-25 08:05–08:10 UTC**, with 120 seconds of
reference warmup and pre-open books. The exporter excludes target wallet trades
and settlement labels. No parameter optimization or holdout scoring was performed.

The source contains 288 book snapshots, two metadata responses and 1,442
reference rows. All **722 spot rows** have topic `crypto_prices`, not the requested
`crypto_prices_chainlink`, and lack `full_accuracy_value`. The original recorder
classifies every non-TWAP topic as spot, so the database name does not prove
Chainlink provenance. The [official migration mapping](https://docs.polymarket.com/migrate/rtds-to-polybolt)
distinguishes those legacy topics; current provider selection and validation are
documented in the [PolyBolt protocol](https://docs.polymarket.com/api-reference/live-data/overview),
checked 2026-11-29. We do not infer the actual vendor from this incomplete legacy export.

Reference observations arrive at only 12–13 distinct millisecond instants per
series across this sample, with gaps up to **60,220 ms** and median event age about
30 seconds. Reference histories were stored with timestamp deduplication and no
raw frame sequence. Each book has 72 observations, maximum receive gaps
5,012–5,251 ms, and the recorder retained only five levels. There are 40 empty
book sides and nine observed tick changes that the legacy normalized adapter
must fence rather than reinterpret on the old grid.

An explicit `--legacy-diagnostic` replay uses receive-time availability, documented
tie handling, fixed r4 WVM constants, a 250 ms diagnostic clock, and a separate
synthetic 200-unit paper account. Quote windows are seconds 30–270. No missing
reference, depth, sell-aggressor trade or original account state is invented.

| Result | Debug and Release |
| --- | --- |
| Committed events including parameter revision | 2,021 |
| Valuation observations | 4,042 |
| Model calls with book/window coverage | 851; all unavailable |
| Policy observations | 9,480; all `InvalidFv` |
| Ready model values / simulated executions | **0 / 0** |
| Comparison status | **`no_ready_model`** |
| Final state SHA-256 | `82321f79ec0b34c9d7d0404b9da87fa4da927a2cdb2a0fd3b879a879ab2c731a` |

Of the valuation observations, 1,670 are outside the quote window, 1,519 lack
paired book coverage, two are paused, 663 lack fresh spot and 188 lack fresh
volatility inputs. Python agrees with the unavailable model results. This is
evidence of rejecting insufficient recorded inputs, **not ready-price parity,
fill calibration, returns or FVM qualification**. Default import exits 2 after
writing only a quality report. The diagnostic flag cannot change its qualification.

## Engineering verification

- `pm-engine --all-features` tests: **326 passed, zero failed, 11 ignored**, in each
  of Debug and Release. The 11 existing isolated fixtures were not run separately.
  One new Rust test checks bounded output and write failure.
- Clippy with warnings denied: all features/all targets, auto-strategy/all targets,
  and default/all targets. Formatting and shell syntax passed.
- Existing pinned-source comparisons: 1,047 model cases and 1,409 policy cases
  in each profile, retaining their previously documented numerical/causal differences.
- Six Python boundary tests cover receive-time availability, exact legacy price
  scaling, default rejection before a binary opens, future/duplicate/token rejection,
  tick fencing, and assertions-disabled rejection.
  Tests and both pinned component suites also pass under Python 3.14.8; the reports
  match the original Python 3.9.6 runs exactly. Remote export used Python 3.12.3.
- New process tests create maker/taker histories with frozen `cd7e8be` writers.
  The maker trace proves the Down decision sees the Up reservation; later calls
  see actual simulated fills. Both traces match Python and ordinary resimulation.
- Existing paired and cash-budget process suites pass in both profiles with frozen
  old readers/writers. Journal bytes and state hashes remain unchanged.
- **One actual SIGKILL per profile** interrupts export from a copy of the real
  diagnostic journal. The incomplete artifact is rejected. Re-audit/resimulation
  restores the identical final digest without changing journal segment bytes.
- The real Debug/Release accounts, effective parameters, inputs, quality reports,
  comparison reports and complete 20 MiB audit outputs are byte-identical.
- `ci_paired.sh` now includes the new process and input-boundary tests. The whole
  script was not rerun this milestone; the targeted commands above were run.

The shared runtime's observation methods default to no-ops. The exporter uses
the existing loader, policy, matcher and shared account. No persistent schema,
execution policy, fee algorithm, threshold, latency limit or dependency changed.
The audit's exclusive open can perform the loader's existing recovery/cache work;
it is for a stopped journal or a copy and is not an online read API.

## Artifacts and reproduction

`source.jsonl.gz` preserves the selected public input export, including capture
hash, source timestamps and receive timestamps. `audit.jsonl.gz` is the entire
identical audit, not a selection of successful decisions. `events.json.gz`, config,
parameters and final account reproduce the diagnostic. `comparison.json` records
the zero-ready result. `environment.json` pins compiler, host and engine hashes;
`validation.json` records command scope and the implementation patch hash.
`manifest.json` hashes every delivered artifact except itself.

The reusable read-only exporter was independently rerun against the source; all
1,732 non-manifest records matched the first export exactly. The manifest's export
timestamp differs on a new read. Keep the frozen input to reproduce these hashes.

```sh
gzip -dc docs/evidence/recorded-strategy-audit/source.jsonl.gz > /tmp/recorded-source.jsonl
python3 scripts/replay_recorded_strategy.py /tmp/recorded-source.jsonl \
  --output /tmp/recorded-replay --binary target/release/pm-engine --legacy-diagnostic
python3 scripts/smoke_paired_audit.py --binary target/release/pm-engine \
  --crash-journal /tmp/recorded-replay/journal --output /tmp/audit-crash.json
```

Earlier diagnostic attempts correctly exposed empty book sides and dynamic tick
changes; the importer now preserves empty sides and records a book fence for an
unsupported tick change. No freshness limit was relaxed. The first diagnostic
used a window opening at second 0; final evidence uses the pinned source's second
30 opening. This was a source-contract correction, not fitting a trading outcome.

Next: acquire qualified continuous reference and book observations, then exercise
ready decisions and independent execution calibration. Operational soak/recovery
and the fresh FVM evaluation remain separate unfinished work.
