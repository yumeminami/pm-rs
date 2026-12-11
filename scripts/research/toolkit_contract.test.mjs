import assert from "node:assert/strict";
import { resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

assert.ok(process.env.TOOLKIT_DIR, "set TOOLKIT_DIR to the pinned Toolkit checkout");
const toolkit = await import(pathToFileURL(resolve(process.env.TOOLKIT_DIR, "src/index.ts")));
const fill = {
  proxyWallet: "wallet", asset: "up", conditionId: "condition",
  side: "BUY", price: 0.5, size: 30, timestamp: 100, transactionHash: "tx",
};

test("Toolkit mix collapses repeated economics and different prices within the same second", () => {
  const mix = toolkit.computeExecutionMix([fill, { ...fill }, { ...fill, price: 0.51 }], []);
  assert.equal(mix.total, 1);
});

test("Toolkit 1-second default markout window can be priced entirely by a pre-fill print", () => {
  const [result] = toolkit.computeMarkout(
    [fill], [{ ...fill, proxyWallet: "other", price: 0.25, timestamp: 99 }], { taus: [1] },
  );
  assert.equal(result.mine.n, 1);
  assert.equal(result.mine.meanCents, -25);
});

test("Toolkit activity client stops early when an empty page still provides a cursor", async (t) => {
  const fetch = t.mock.method(globalThis, "fetch", async (url) => {
    const next = new URL(url).searchParams.get("cursor");
    return Response.json(next ? {
      data: [{ transaction_hash: "tx", type: "TRADE" }],
      pagination: { has_more: false, next_cursor: null },
    } : { data: [], pagination: { has_more: true, next_cursor: "next" } });
  });
  const result = await toolkit.fetchActivityPages("user", { maxPages: 3, type: "TRADE" });
  assert.equal(fetch.mock.callCount(), 1);
  assert.deepEqual(result.rows, []);
  assert.equal(result.likelyIncomplete, false);
});

test("Toolkit fee basis puts an unrecognized side into the zero-fee bucket", () => {
  const basis = toolkit.computeFeeBasis([{ side: "", size: 10, price: 0.5, usdcSize: 5.1 }]);
  assert.equal(basis.chargedFills, 0);
  assert.equal(basis.zeroFeeFills, 1);
});
