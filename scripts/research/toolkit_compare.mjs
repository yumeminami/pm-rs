import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const wallet = "0xd84403efd50b49a1d8a7181627e00307e6ea5908";
const [toolkitDir, historyDir, snapshotPath, fetchFlag] = process.argv.slice(2);
if (!toolkitDir || !historyDir || !snapshotPath || (fetchFlag && fetchFlag !== "--fetch")) {
  throw new Error("usage: node toolkit_compare.mjs TOOLKIT POLYMARKET_OUTPUT SNAPSHOT.json [--fetch]");
}

const toolkit = await import(pathToFileURL(resolve(toolkitDir, "src/index.ts")));
const read = async (path) => JSON.parse(await readFile(path, "utf8"));
const sameWindow = resolve(historyDir, "btc5-fvm-same-window-2026-12-06");
const receiptDir = resolve(historyDir, "btc5-fvm-spot-timing-2026-12-06/source-replay-6");
const receipts = await read(resolve(receiptDir, "fees/fee-reconciliation.json"));
const gamma = await read(resolve(receiptDir, "gamma.json"));

const economicsKey = (r) => JSON.stringify([
  r.conditionId, r.transactionHash, r.asset, r.side, r.timestamp, r.price, r.size,
]);
const groupKey = (tx, token, side) => JSON.stringify([tx, token, side]);
const total = (rows, field) => rows.reduce((sum, row) => sum + row[field], 0);

async function pages(path, params) {
  let cursor = null;
  const cursors = new Set();
  const rows = [];
  for (let i = 0; i < 40; i += 1) {
    const page = await toolkit.fetchDataV2Page(path, { ...params, limit: 1000 }, cursor);
    rows.push(...page.rows);
    cursor = page.nextCursor;
    if (cursor === null) return { rows, pages: i + 1 };
    if (cursors.has(cursor)) throw new Error(`repeated cursor for ${path}`);
    cursors.add(cursor);
  }
  throw new Error(`page budget exceeded for ${path}`);
}

async function capture() {
  const starts = Object.keys(receipts).map(Number);
  const condition = Object.values(gamma).map((m) => m.conditionId).join(",");
  const activity = await pages("/activity", {
    user: wallet, type: "TRADE", condition, start: Math.min(...starts), end: Math.max(...starts) + 299,
  });
  const lifecycle = {};
  for (const type of ["REDEEM", "MERGE", "SPLIT"]) {
    lifecycle[type] = await pages("/activity", { user: wallet, condition, type });
  }
  const markets = {};
  for (const [start, market] of Object.entries(gamma)) {
    const condition = market.conditionId;
    markets[start] = {
      fills: await pages("/trades", { condition, user: wallet, taker_only: false }),
      taker: await pages("/trades", { condition, user: wallet, taker_only: true }),
      prints: await pages("/trades", { condition, taker_only: true }),
    };
  }
  return { capturedAt: new Date().toISOString(), activity, lifecycle, markets };
}

if (fetchFlag === "--fetch") {
  await writeFile(snapshotPath, JSON.stringify(await capture()), { flag: "wx" });
}
const snapshotBytes = await readFile(snapshotPath);
const snapshot = JSON.parse(snapshotBytes);

async function historicalMix(cohort) {
  const rows = {};
  for (const part of ["all", "taker"]) {
    rows[part] = [];
    for (const offset of [0, 12, 24, 36]) {
      const raw = await read(resolve(sameWindow, `raw-${cohort}-${offset}-${part}.json`));
      rows[part].push(...raw.flatMap((page) => page.data.map(toolkit.toV1TradeRow)));
    }
  }
  const mix = toolkit.computeExecutionMix(rows.all, rows.taker, { rowLimit: Infinity });
  // Check the same reported time span using a multiset. Keep identical economics.
  const takerCounts = new Map();
  for (const row of rows.taker) {
    const key = economicsKey(row);
    takerCounts.set(key, (takerCounts.get(key) ?? 0) + 1);
  }
  const inSpan = rows.all.filter((r) => r.timestamp >= mix.window.from && r.timestamp <= mix.window.to);
  let matchingTakerRows = 0;
  for (const row of inSpan) {
    const key = economicsKey(row);
    if (takerCounts.get(key) > 0) {
      matchingTakerRows += 1;
      takerCounts.set(key, takerCounts.get(key) - 1);
    }
  }
  return {
    rawAll: rows.all.length, rawTaker: rows.taker.length, toolkit: mix,
    distinctWithPrice: new Set(inSpan.map(economicsKey)).size,
    multiset: { total: inSpan.length, takerMatched: matchingTakerRows },
  };
}

function summarizeFees() {
  const activity = snapshot.activity.rows.map(toolkit.toV1ActivityRow);
  const groups = new Map();
  for (const row of activity) {
    assert.equal(row.proxyWallet, wallet);
    const key = groupKey(row.transactionHash, row.asset, row.side);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  const windows = [];
  for (const [start, receipt] of Object.entries(receipts)) {
    const taker = new Set(snapshot.markets[start].taker.rows.map((r) =>
      groupKey(r.transaction_hash, r.token_id, r.side)));
    const comparable = [];
    let quantityMismatch = 0;
    let missing = 0;
    let chainNotReconciled = 0;
    for (const group of receipt.groups) {
      if (!group.reconciled || group.fee == null) {
        chainNotReconciled += 1;
        continue;
      }
      const rows = groups.get(groupKey(group.transaction, group.token_id, group.side)) ?? [];
      if (!rows.length) {
        missing += 1;
        continue;
      }
      if (Math.abs(total(rows, "size") - group.shares) > 0.00001) {
        quantityMismatch += 1;
        continue;
      }
      comparable.push({
        chain: group.fee, api: toolkit.computeFeeBasis(rows).totalFees,
        inTaker: taker.has(groupKey(group.transaction, group.token_id, group.side)),
      });
    }
    windows.push({
      start: Number(start), receiptGroups: receipt.total_groups, matched: comparable.length,
      quantityMismatch, missing, chainNotReconciled, gross: receipt.gross,
      chainFees: receipt.recorded_fees, lessChainFees: receipt.pnl_less_chain_fees,
      matchedChainFees: total(comparable, "chain"), matchedActivityFees: total(comparable, "api"),
      disagreements: comparable.filter((r) => Math.abs(r.chain - r.api) > 0.00001).length,
      positiveFeeGroups: comparable.filter((r) => r.chain > 0).length,
      positiveFeeMissingFromTaker: comparable.filter((r) => r.chain > 0 && !r.inTaker).length,
      zeroFeeInTaker: comparable.filter((r) => r.chain === 0 && r.inTaker).length,
      absoluteFeeError: comparable.reduce((sum, r) => sum + Math.abs(r.chain - r.api), 0),
    });
  }
  return { activityPages: snapshot.activity.pages, activityRows: activity.length, windows };
}

function futureMarkout(fills, prints, taus) {
  const byToken = Map.groupBy(prints, (row) => row.asset);
  return taus.map((tau) => {
    const values = [];
    for (const fill of fills) {
      const windowEnd = Number(gammaStart.get(fill.conditionId)) + 300;
      const target = fill.timestamp + tau;
      if (target >= windowEnd) continue;
      const selected = (byToken.get(fill.asset) ?? []).filter((r) =>
        r.timestamp > fill.timestamp && r.timestamp < windowEnd && Math.abs(r.timestamp - target) <= 5);
      const qty = total(selected, "size");
      if (qty <= 0) continue;
      const reference = selected.reduce((sum, r) => sum + r.price * r.size, 0) / qty;
      values.push(100 * (reference - fill.price) * (fill.side === "BUY" ? 1 : -1));
    }
    return {
      tau, n: values.length, coverage: values.length / fills.length,
      meanCents: values.length ? values.reduce((a, b) => a + b, 0) / values.length : null,
    };
  });
}

const gammaStart = new Map(Object.entries(gamma).map(([start, market]) => [market.conditionId, start]));
const marketEntries = Object.entries(snapshot.markets);
const fills = marketEntries.flatMap(([start, market]) => market.fills.rows
  .filter((r) => Number(start) <= r.timestamp && r.timestamp < Number(start) + 300)
  .map(toolkit.toV1TradeRow));
const prints = marketEntries.flatMap(([, market]) => market.prints.rows.map(toolkit.toV1TradeRow));
const capped = marketEntries.flatMap(([, market]) => market.prints.rows.slice(0, 1000).map(toolkit.toV1TradeRow));
const taus = [1, 5, 10, 30, 60];
const options = { taus, excludeAddress: wallet };

console.log(JSON.stringify({
  snapshotSha256: createHash("sha256").update(snapshotBytes).digest("hex"),
  capturedAt: snapshot.capturedAt,
  mix: { morning: await historicalMix("morning"), evening: await historicalMix("evening") },
  fees: summarizeFees(),
  markout: {
    fills: fills.length, prints: prints.length, cappedPrints: capped.length,
    marketPrintCounts: Object.fromEntries(marketEntries.map(([start, m]) => [start, m.prints.rows.length])),
    toolkitCapped: toolkit.computeMarkout(fills, capped, options),
    toolkitAllPrints: toolkit.computeMarkout(fills, prints, options),
    strictlyFuture: futureMarkout(fills, prints, taus),
  },
}, null, 2));
