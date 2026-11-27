# Python baseline pin

Read-only evidence captured on Ireland (`polybot-ie`, hostname
`ip-172-26-2-153`) at **2026-11-27 23:40:59 Asia/Shanghai**
(2026-11-27T15:40:59Z), plus git pins taken from
`yumeminami/polymarket` on rd001 in the same session.

Nothing on Ireland was written, restarted, or reconfigured. V8 remains
frozen. `.env`, API keys, builder keys, `wallets.db`, and the
activation secret were not read. Shared venvs
(`/opt/polybot/.venv`, `/opt/poly-maker/.venv`) were not used.

`/opt/polybot` is not a git repository. There is no `current` or
`release` symlink under `/opt/polybot`. The running Manager is pinned
by the systemd drop-in, file SHA-256 sums, and a unique full-set match
against `yumeminami/polymarket`.

## 1. yumeminami/polymarket git pins

| Ref | Full SHA | Commit date (Asia/Shanghai) | Subject |
|---|---|---|---|
| `origin/main` | `203494de3a9bc29f1b77d5cdb28d19f5f572fd70` | 2026-11-26 17:31:13 | Merge pull request #4 from yumeminami/feat/polybolt-chainlink-feed |
| PR #5 tip / `feat/live-probe-real-client` | `fbfaab16f9b1fa41137a2128de4c4acb075f4261` | 2026-11-27 01:22:56 | live-probe: exact order lookup maps HTTP 200 null/empty body to NOT_FOUND (null_body) |

PR #5: https://github.com/yumeminami/polymarket/pull/5
(open, not merged; head `fbfaab1`, base `f7811bb7c0e30321f7dce00160794ec8f81ff824`).

The best git pin for the **running Manager / execution tree** is not
`main`. It is:

| Pin | Full SHA | Commit date (Asia/Shanghai) | Subject |
|---|---|---|---|
| Ireland `unified-20261125-r4` match | `7f2e451478aff4d66dfe4faa00c8e530625c798e` | 2026-11-25 21:49:18 | Add BTC15 and enable 15-minute markets for pair strategies |

`7f2e451` is an ancestor of `origin/main`. `origin/main` has since
diverged: `manager.py`, `execution.py`, `paper_bot.py`, and
`livetrade.py` no longer match the files Ireland is running.

## 2. Ireland: polybot-manager (running)

`systemctl show -p ExecStart,ActiveEnterTimestamp,ActiveState,MainPID,FragmentPath polybot-manager`:

| Field | Value |
|---|---|
| ActiveState | `active` (running) |
| MainPID | `864867` |
| ActiveEnterTimestamp | Fri 2026-11-27 06:11:52 UTC = **2026-11-27 14:11:52 Asia/Shanghai** |
| FragmentPath | `/etc/systemd/system/polybot-manager.service` |
| Effective ExecStart | `/opt/polybot/.venv/bin/python /opt/polybot/releases/unified-20261125-r4/manager.py` |

The unit file still says `WorkingDirectory=/opt/polybot` and
`ExecStart=... /opt/polybot/manager.py`, but
`/etc/systemd/system/polybot-manager.service.d/unified.conf` overrides
both:

```
WorkingDirectory=/opt/polybot/releases/unified-20261125-r4
ExecStart=/opt/polybot/.venv/bin/python /opt/polybot/releases/unified-20261125-r4/manager.py
Environment=POLYBOT_BASE=/opt/polybot
```

`/opt/polybot/releases/` contains `mmwvm-20261125-r1`,
`mmwvm-20261125-r2`, `unified-20261125-r3`, and
`unified-20261125-r4`. Only r4 is in ExecStart.

r4 itself is not a git checkout and has no `VERSION` / `COMMIT` /
`DEPLOY_MANIFEST.json`. Older r1/r2 releases do have manifests; they
are not what is running.

### SHA-256 of the running r4 tree vs `7f2e451`

All of the Manager / execution / strategy files that exist both in r4
and in `7f2e451` match, including `manager.py`, `execution.py`,
`paper_bot.py`, `dual_mm.py`, `wvm.py`, `mm_feed.py`,
`chainlink_feed.py`, and the `strategies/*.py` files present in r4.

| Path in r4 | SHA-256 | vs `7f2e451` |
|---|---|---|
| `manager.py` | `cf2ca863173134d10a783516dd3202c9fef2adc12c780b4b5fbee43090cfc877` | match |
| `execution.py` | `bf704ecc744d7f38749c63d3bb9728705a9ee04f4968d8f0fb926b8f8d9acb98` | match |
| `paper_bot.py` | `47a66c64cc77f8ef6a97a95480d2b3639933a8b016c3c5cb67cfab6c7732dd75` | match |
| `botctl.py` | `83aa6d6102e5e3a4df17454a589d5bf25d6d5037f34a710c83f2961d748e77b5` | match |
| `dual_mm.py` | `dfec64113b7c7aa6c4eff1260a7ee4e6eb2e9f2e3543145a476d2a9453c8e09e` | match |
| `dual_cl.py` | `22ff08341dec914dd9a37b092dfef69a62b37e521210396084df4b3c18d43ae0` | match |
| `mm_feed.py` | `77ccbf05ccf45c3f9dde831d6cb53dfa25644506425820995112a9b4ba194642` | match |
| `chainlink_feed.py` | `dd598aa6695b96275d1e62ebd089dff5a83c9632749c8e0606b078090f4c517f` | match |
| `exec_log.py` | `c3eb81a9dcff6b315ee94df453d67d69b36dffeff5741c3ffd86f0c34b81a3a1` | match |
| `ws_feed.py` | `468c9396b5a5b07bc6ea6311132b17b51756d9965da12486f0880629217f6c77` | match |
| `wvm.py` | `9a424091c10439650485cb648dfd323308cfdf834574688290b0831353bf9b12` | match |
| `mm_simulation.py` | `4394b560e5263dbd7039f06684bd2f48a58e90e3b1708dfd5ac758100152bd73` | match |
| `telemetry.py` | `72ac902ddcc5f8aca0302db20122eb7bc722b6cf0cfd2031abeafa53c1d08afd` | match |
| `tape.py` | `81d482d52f4d73d0f4978f3b4f87c2e7c944e76ef66e3ab8eee9de1beebe800d` | match |
| `rebates.py` | `f89adac4ada8d602963657ef22762f3aaad3454e4dfb7da4df6923f91dbd5311` | match |
| `rsi.py` | `58d1b148901e47eefe4cb04bbb9f730541ff554527a7b77f5f65ef4acc252a64` | match |
| `rsi_tune.py` | `6e420fc374e0c80911feac6285a07a41785843518eb4523e4281a4114e40b071` | match |
| `strategies/*.py` (all eight files present in r4, including empty `__init__.py`) | (see Ireland listing) | match |

Three files exist in both trees but **do not** match `7f2e451`. They
are operator-facing, not on the ExecStart path:

| Path in r4 | Ireland SHA-256 | `7f2e451` SHA-256 |
|---|---|---|
| `dashboard.py` | `73229928da6ce66022ab951332df395fa7520b7b5d7287be42a994c5f3a97f77` | `624aa3e8e142c175dd47f1bb87b45df7a024299c26fe1ce9e261779fec54ac41` |
| `tui.py` | `bdaac7ef1869a489cd33f5422e0755b32930512dce09e90800aa574c71d8abb1` | `cc54d30ff3d79bce5c3a297b1e493972f0cfabdff1ea4d89a86ae12cc842cebc` |
| `tools/mmwvm_watch.py` | `adb130a8cf3ee421944281e8977870e6c4d970b9c7743bfd9abcb99af46e2173` | `bd12051cd123be2be6f80feb1d2faed63a6ee31d9488186763c542d22f842fef` |

r4 also contains older helper scripts that are **not in** `7f2e451`
(`bot_manager.py`, `daily_report.py`, `dual_bot.py`, `fvm_capture.py`,
`main.py`, `status*.py`, `walkforward*.py`, and similar). Those are
leftovers in the release directory, not evidence of a different
running engine.

`7f2e451` also has `livetrade.py` and various `tools/*.py` files that
are not copied into the r4 directory. The live path does not load
`livetrade` from r4; see the next section.

### `/opt/polybot/manager.py` is not what is running

A second copy of the tree sits at `/opt/polybot/*.py`. Its
`manager.py` SHA-256 is
`6cfea03d60e9d5184c37a731bec9c27f824f7fbac36f40b483cab806aa2218a7`,
which matches commits up through `982a0b3` (2026-11-25 21:44:30
Asia/Shanghai) and is **older than** `7f2e451`. `paper_bot.py` there
also differs from r4. This checkout is not in ExecStart.

## 3. Ireland: `/opt/poly-maker/livetrade.py`

`PolymarketBroker` (r4 `execution.py:247-255`) inserts
`POLY_MAKER_DIR` (default `/opt/poly-maker`) on `sys.path` and imports
`livetrade`. `/opt/poly-maker` is not a git repository.

| Field | Value |
|---|---|
| Path | `/opt/poly-maker/livetrade.py` |
| Size / mtime | 31352 bytes, 2026-11-25 09:10:28 UTC = **2026-11-25 17:10:28 Asia/Shanghai** |
| SHA-256 | `e520812db16ead9fe028cb14df72a995f9abde1592891d03450323d854056aed` |
| vs `7f2e451:livetrade.py` | **match** |
| vs `origin/main:livetrade.py` | different (`baf1c9a2c38bfd3b253cc813647da2ba661127d773cabac48b67a4b32857a729`) |

The shared venv `/opt/poly-maker/.venv` was not used or modified.
Dotfiles under `/opt/poly-maker` were not read.

## 4. Ireland: live-probe

```
/opt/live-probe/current -> releases/fbfaab16f9b1fa41137a2128de4c4acb075f4261
```

`/opt/live-probe/current/manifest.json` (written at
2026-11-26T17:23:34.295564+00:00 = **2026-11-27 01:23:34 Asia/Shanghai**):

```json
{
  "sha": "fbfaab16f9b1fa41137a2128de4c4acb075f4261",
  "branch": "feat/live-probe-real-client",
  "sdk_versions": {
    "py-clob-client-v2": "1.0.2",
    "py-builder-relayer-client": "0.0.2|0.0.3"
  }
}
```

The manifest also lists SHA-256 sums for every staged
`live_probe/*.py` and `deploy/live-probe/*` file. The staged SHA
`fbfaab16f9b1fa41137a2128de4c4acb075f4261` is exactly PR #5 tip.

`live-probe-btc5.service` is `inactive` / `dead`.
`ActiveEnterTimestamp` is empty. ExecStart (not running) is:

```
/opt/poly-maker/.venv/bin/python -B -m live_probe.runner run
  --config /opt/live-probe/current/deploy/live-probe/config.btc5.frozen.json
  --state-dir /opt/live-probe/state
```

Other staged release directories under `/opt/live-probe/releases/`
exist (`22962fd`, `5e812f8`, `f8d77cf`, …). Only `current` points at
`fbfaab1`.

## 5. Ireland: nautilus-paper-v5@*

Template: `/etc/systemd/system/nautilus-paper-v5@.service`.
Instances `nautilus-paper-v5@ask`, `@dual_mm`, and `@wvm` are all
`inactive` / `dead` with an empty `ActiveEnterTimestamp`.

Each instance would execute, if started:

```
/home/ubuntu/nautilus-paper/20261126-v5-runtime/venv/bin/python
  tools/run_nautilus_sandbox.py --strategy %i
  --output /home/ubuntu/nautilus-paper/20261126-v5/runs/%i
  --redis-port 16379 --seconds 1800 --continuous
```

Working directory: `/home/ubuntu/nautilus-paper/20261126-v5/source`.

Version evidence (read-only JSON, no secrets):

| File | Pin |
|---|---|
| `.../20261126-v5/source/deployment_manifest.json` | `"engine": "NautilusTrader"`, `"execution": "Sandbox"`, `"version": "2.0.0rc9"`, `"real_orders": false`, plus per-file SHA-256 sums |
| `.../20261126-v5-runtime/runtime.json` | `sdk_version` `2.0.0rc9`, CPython 3.13.18, wheel SHA-256 `c8803754fead5bb59e3cdf0ba6903fcc7062ed2990868944485fc889415abc6d`, `prepared_at` 2026-11-26 01:51:52 UTC = **2026-11-26 09:51:52 Asia/Shanghai** |

Related units observed, not started by this work: `nautilus-paper-v5-rsi.path` is
`active`/`waiting` (since 2026-11-26 01:51:16 UTC =
2026-11-26 09:51:16 Asia/Shanghai). Candidate / redis units are
failed or inactive. None of them were restarted.

## 6. How to treat these pins in pm-rs

- **Live-probe / CLOB adapter / never-existed rule / 200-null lesson:**
  `fbfaab16f9b1fa41137a2128de4c4acb075f4261` (PR #5 tip, also what
  `/opt/live-probe/current` stages).
- **Running Manager, `execution.py`, `paper_bot.py`, and `livetrade.py`:**
  `7f2e451478aff4d66dfe4faa00c8e530625c798e`, confirmed by SHA-256
  on Ireland.
- **Latest `yumeminami/polymarket` main (not deployed):**
  `203494de3a9bc29f1b77d5cdb28d19f5f572fd70`. The order-state table
  also describes this tree, because it is the current main-engine
  source and it already contains fail-closed submit / cancel behaviour
  that r4 does not run.
