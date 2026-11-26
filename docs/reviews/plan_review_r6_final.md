<!-- Seeded final plan review (round 6, PASS). Same scrub pass as docs/RUST_REBUILD_PLAN.md (no keys, wallet addresses or IPs present; internal names kept on purpose); text unchanged. -->

# Plan review, round 6 final: line check on v6.1
Reviewer: Antirez · Reviewer | Plan v6.1: /workspace/poly-research/rust_rebuild_plan_20261126.md (1326 lines) | Date: 2026-11-27 (Asia/Shanghai)

## 0. Method

- Line check only, as asked. Read-only. No Codex (as instructed). Nothing posted. No Ireland access. No secrets read.
- **Real diff run:** `diff plan_round6_backup.md rust_rebuild_plan_20261126.md` (the backup is 1312 lines, the same length as the v6 I reviewed). 1312 → 1326 lines, 42 diff lines, **10 hunks**: title (L1), date (L3), L9 summary, L25 change log, L597 (was L594), L602 (was L599), L821 (new), L922 (was L918), L950 (was L946), 8.5 rows (L1239-L1248, new). **Nothing else changed.** No hunk touches 2.1, 2.7, 3.3, gate E or any schema.
- "L123" = line of the v6.1 plan file. Dispositions read from `plan_response_r6.md`; every claim there is checked against plan text below.

## 1. Status

| # | Item | Status | Evidence (v6.1) |
|---|---|---|---|
| F80 | Stop file not durable (P1) | **RESOLVED** | **Path:** `/var/lib/pm/STOP`, on persistent storage, same filesystem as the engine journal, "not `/run`, not any tmpfs"; temp file + `rename` + directory fsync kept; content `kill_id`, time, reason (L597). The v6 text is kept only as history ("原写 `/run/pm/STOP`… 所以持久不成立", L597, L9). **Search:** `/run/pm/STOP` appears only in that history (L9, L597). The only other `/run/pm` hit is the control socket `/run/pm/engine.sock` (L587), which is not the stop file. **Read in `PostOrder`:** `stat` after `SendPermit`, before the socket write (L597). **Read at startup:** `pm-engine` checks it before opening the journal, loading credentials or binding the socket; exits non-zero, no orders, no heartbeat; a hand-started binary too, not only systemd; `ExecStartPre` is the second check (L597). L821 repeats it in the pre-flight: stop file looked at before pre-checks, credentials not loaded. **Clear rule:** only `pm-ctl clear-stop` with an approval id (same approval ids as `RESUME`); start, crash and restart must never delete it (L597, L821). **EX-2 reboot variant** (L602): file present, remount `/var/lib/pm` or exit and re-run `pm-engine` and `ExecStartPre` → engine refuses to start, `ExecStartPre` refuses, **POST count 0 until `clear-stop` with approval**, `clear-stop` without an id must fail and the file must stay. That asserts no POST after the simulated reboot. **FP43** (L922): file at `/var/lib/pm/STOP` still there after restart ("persistent volume"). **Incident row 15** (L950): adds the "restart after emergency stop wipes the latch" case and points at the EX-2 reboot variant. **Runbook** end note "相关：引擎急停闩": same path, same clear rule, "do not delete the file by hand to restore service". |
| F71 | `pm-kill` fence | **RESOLVED** | F80 was its only open point (round-6 table). |
| F81 | Hash gate strata, bootstrap, runtime check (P2) | **TRACKED** | 8.5 row L1244: zero mismatches, strata list (exchange variant incl. neg-risk, side, GTD/expiry, field ranges), 20 as floor (ours), who places the M2 probe order (not the live engine) and under which one-shot approved config, per-POST compare with `closed gate → no new orders → P0`, E1 evidence = "M1b logs + M2 probe". **Owner:** Forge · Builder; test Antirez · Reviewer. **Milestone:** (a)(d) M1b; (b)(c) M2. Done-mark present. |
| F82 | Contradicted terminal states (P2) | **TRACKED, governing text stated** | 8.5 row L1245 says which text governs until STATE_TABLE.md exists: **Void follows the L260 prose** (→ Unknown, P1; reopen only on a positive gate-G lookup; off-book lookup → Filled or Cancelled by `size_matched`); **Rejected follows L257 condition A plus L258 gate G** (condition holds, goes pending, state unchanged, no pause). It records the L413 table conflict and that T-7 (L378) does not test the Unknown move, says the table row, the remainder-reservation rule, the T-7 variants, the "ours" label and the upper-bound choice are left for the design PR. **Owner:** Forge · Builder (STATE_TABLE.md), Antirez · Reviewer (test). **Milestone:** M0 design PR, test M2. **Contradiction check:** the plan does not edit L413, so the table still reads "unchanged (pending)" for a Void order with a trade; the plan now says explicitly, in the same document, that the L260 prose governs. That is "plan says the prose governs", the accepted option. The L413 row is not annotated; see F86(a). |
| F83 | Class 2 and FP40 not aligned with (a0) (P2) | **TRACKED** | Row L1246; cites L669 and L674 (correct in v6.1). Owner Forge · Builder; M0 design PR. |
| F84 | `pm-kill` hardening (P2) | **TRACKED** | Row L1247: `SIGCONT`, PID reuse, last-resort `SIGKILL`, unresolved `Prepared` at exit, barrier after the final `stat`, P0 not via the engine, `--selftest` into gate E ④, systemd stop transaction. Owner Forge · Builder, Antirez · Reviewer (tests). M2. |
| F85 | Clock bound wording, runbook last step (P2) | **TRACKED** | Row L1248; cites L500 vs L296 (correct, v6 L497/L293 + 3). Owner Forge · Builder. M0 design PR. The runbook last-step fix itself is still pending, as the row says. |

All five rows carry an owner, a milestone and a done-mark. Row line numbers cited inside them (L257, L258, L260, L378, L413, L500, L296, L669, L674) were each checked against v6.1 and are right.

## 2. Anything else slipped in?

No. The 10 hunks are all in the list above. I read L9, L25, L597, L602, L821, L922, L950, the 8.5 rows and the runbook note in full. No P0 or P1.

Two small points, both P2, not blocking (add as 8.5 rows, owner Forge · Builder, M0 design PR):

**F86 · P2 · R4, R1**
- (a) L413 table row has no pointer to the F82 note; a reader of the table alone misses it. Add "see 8.5 F82" in the row.
- (b) "Same filesystem as the journal" (L597) is checkable only if the journal path is written down. The plan names no journal directory. State it (for example `/var/lib/pm/journal/`) and make `pm-ctl check` verify the two share a mount.
- (c) If the stop file cannot be written because that filesystem is full, `pm-kill` falls to the exit-2 branch (L597 step 4, F84 covers the follow-up). Worth one sentence.
- (d) `pm-engine` now exits non-zero at start when the file exists. Under `Restart=on-failure` that is a crash loop. Use a dedicated exit code with `RestartPreventExitStatus`, and say so in the deployment note (L602 already mentions `WatchdogSec`).

## 3. Verdict

**PASS** (no open P0 or P1; F80 resolved; F71 resolved; F81-F86 are tracked P2).

## 4. Gate

By the public principles, antirez would merge this plan as the start of the work, because the design is small and each money path writes before it sends and can be replayed, and the last P1 was a path and a test line that are now in the text: the emergency-stop latch sits on persistent storage, is read in `PostOrder` and at engine start, and is cleared only by a human with an approval id. That is a judgment about the plan only. It is not approval to go live: code is merged PR by PR, and the live gate is the user's.

## 5. What carries forward

**To per-PR code review**
- **Every PR:** R1-R16 on the diff. The ones that bite first: R5 (write before send), R6 (replay), R7 (crash points), R12 (size; `pm-venue` re-evaluation at 3000 lines, ours), R3 (CI venue-word check, L845).
- **Backlog 8.5** (L1228-L1248), by milestone:
  - M0 design PR: F69(2,3), F75(a,b) spec, F78, F82 (table row, Rejected/Void remainder, T-7 variants, "ours" label, upper bound), F83, F85, F86.
  - M1b: F81 (a)(d) hash-gate strata and E1 wording.
  - M1c: F76 redaction before every persistence exit, canary test.
  - M2: F69 tests, F72(d), F75 implementation, F78, F81 (b)(c), F84 (all `pm-kill` hardening items, including `--selftest` and the systemd stop transaction).
  - Open and unscheduled: F61(d), waiting for the Codex pass to be accepted as process (L1240 area, "审查官 F61(d)").
- **Tests I own as reviewer:** EX-1 and EX-2 (including the reboot variant and the post-`stat` barrier), T-1..T-7 and their F82 variants, FP40-FP43, RPC-1..RPC-9, the `reparse` golden test.

**Deferred user sign-offs at gate E (L1014, L1019)**
- ① at least two RPC providers: names, cost, approval (Helm · Operations / you).
- ② hash gate E1 and `hash_gate_evidence` per used (version, sig type) (Forge · Builder); needs your approval of the read-only M1b export of the Ireland probe logs, or the check waits for the M2 probe.
- ③ start-up ownership state; your `exclusive_account` decision, only if you want it (the reviewer recommends off).
- ④ `pm-kill` EX-2 and FP43 passing (Antirez · Reviewer / Forge · Builder).
- ⑤ lookup lag and `null` reply measurements: not blocking, run at the most conservative rule until measured.
- Also yours: `allow_gtc` stays off unless you approve it, and opening it needs an approved and rehearsed `pauseUser()` runbook; external audit scope and cost (including the `pm-feeds` Gamma and user channel, F65); the 12/20 trigger; the LGPL / Nautilus decision; the DR-1 thresholds; item 8, your approval of each live run.

**What does not carry:** the design is closed. New design changes during implementation go back through a short review.
