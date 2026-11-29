# Authenticated recovery evidence

Base: `4fc0f7b`. This change removes redundant summary construction and replay
work without changing PMJ bytes, automation version 1, policy output or money.
See [design and invariants](../../AUTOMATION_RECOVERY.md).

## Identical retained history

`corpus.pmj.gz` is the complete stopped synthetic cycle journal, with no credential
files. Its uncompressed SHA-256 is
`1e9c1be1ca0c9252f407947ef5007618cf0fb3884175d46a2071958e2d324781`.
It contains 37,015,009 bytes, 24,674 frames and 6,929 automation events over
285,921 ms. The unchanged Release fixture produced it with ten independently
SDK-verified POSTs, four finalized receipt allocations and a real window rollover.
Final cash is 9,196,000, cash fees 4,000 and old-window inventory 1,000,000 per leg.
The six registered instruments include future markets with zero inventory.

Measured on Apple M4, 16 GiB RAM, macOS 27.2 ARM64, Rust 1.93.0, warm filesystem.
These are single uninstrumented runs, not latency percentiles. The timings below
are `/usr/bin/time -l` process wall times; result JSON also records wrapper time.
Sampling was separate. No concurrent build or CPU profiler ran during timing.

| Profile / command | Baseline seconds | New seconds |
|---|---:|---:|
| Debug INFO | 72.24 | 59.64 |
| Debug policy resimulation | 141.95 | 59.62 |
| Release INFO | 4.48 | 3.75 |
| Release policy resimulation | 8.47 | 3.40 |

All eight successful outputs are byte-identical, SHA-256
`d6facc9cf77ce49a71b1fb84168339cf6034e665f67ad6d3cc86fcd8df256ed8`.
Every PMJ hash remained unchanged. The new runs used the original 60-second
deadline. Debug's margin is small: this is **not** a general recovery-time bound.
Peak RSS is about 53 MB for Debug and 46 MB for Release; whole-log memory growth
has not been fixed. Raw resource measurements are retained in the `.time` files.

## Validation and failed trials

- Final scoped Debug engine tests: 74 passed. Final all-feature Release engine
  tests: 154 passed. All-feature and minimal `auto-strategy` Clippy passed with
  warnings denied. Every summary produced by unit tests is compared byte for
  byte with the frozen prior builder, including legacy formats and portfolios.
- Default `scripts/ci.sh` passed: 556 pass occurrences and two configured ignored
  cases across its invocations, not 556 unique tests. Final-source rebuilds
  reproduced both tested binary hashes. `validation.json` records the source
  patch, build commands, binary hashes and artifact hashes.
- Final Debug cycle passed the complete real-window scenario, including offline
  INFO and exact resimulation under the unchanged 60-second deadlines. Ten
  POSTs passed the independent SDK oracle; four receipt allocations preserved
  the expected 9,196,000 cash and 1,000,000 shares per old leg. Source loss before
  Prepared, pause holds, SIGKILL restart without resubmission, new-instrument
  qualification and old pre-cycle-reader refusal passed. This separate fresh
  journal is 31,661,507 bytes. Production placement remained held.
- The previous `4fc0f7b` Release binary read and resimulated that new Debug
  journal with exact stdout equality and unchanged PMJ hashes. Both directions
  of compatibility are therefore checked on independent process histories.
- New tests cover policy disagreement despite self-consistent record hashes,
  atomic failure on malformed records, adjacent-record predecessor tampering,
  and invalidation across other record kinds. The full retained corpus also
  interleaves balances, authorizations, clocks, discovery, orders and control.
- Moving existing JSON values alone measured 66.70 / 66.83 seconds in Debug;
  those diagnostic runs exceeded the acceptance deadline. Direct projections
  initially failed eight compatibility checks because `clob` and `clock` were
  ordered incorrectly. Fixing that order passed the checks, but INFO still hit
  60 seconds. A separate sampled run completed with the expected output; that
  sampled timing is not counted as acceptance.
- The first predecessor-invalidation test used a timestamp from before runtime
  startup. Startup also records an automation event at its current clock, so the
  engine correctly rejected the older test event. The fixture now derives its
  time from the started account. No causality check was weakened.
- Only the final candidate, including narrowly scoped reuse of a verified
  predecessor, passed both old-corpus Debug commands within 60 seconds. Failed
  logs and intermediate measurement reports remain separate from that result.

## Reproduction

Build the baseline and new binaries with `--all-features --locked`, once in the
default Debug profile and once with `--release`. Use the pinned Rust toolchain.
Unpack into a new directory; offline recovery creates its own lock file:

```sh
recovery_dir="$(mktemp -d)"
mkdir "$recovery_dir/account"
gzip -dc docs/evidence/automation-recovery/corpus.pmj.gz > "$recovery_dir/account/seg-00000000000000000001.pmj"
python3 scripts/measure_automation_recovery.py \
  --binary /path/to/pm-engine --account "$recovery_dir/account" \
  --reference docs/evidence/automation-recovery/reference-info.json \
  --output "$recovery_dir/measurement"
```

The measurement script uses copies, compares exact stdout, checks journal hashes
and kills its own process group on timeout. A larger explicit timeout is for
diagnosis only. The baseline required such a timeout; raising it did not satisfy
acceptance. A deliberate 50 ms timeout was also rejected under Python 3.9.6 with
the original journal unchanged. Generate a fresh corpus using `scripts/smoke_automation_service.py
--cycle --retain-account NEW_DIRECTORY` with the other documented fixture flags.

This remains loopback qualification. There is no production placement, Linux or
soak result here. Authenticated segmentation, checkpoints/retirement, realistic
paper execution calibration, full revival/quarantine and redemption remain
unfinished. Faster folding does not make cumulative history bounded.
