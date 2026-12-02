import { test } from "node:test";
import assert from "node:assert/strict";
import { lineTotal } from "../src/pricing.ts";

test("small order pays full price", () => {
  assert.equal(lineTotal({ unitCents: 1000, qty: 3 }), 3000);
});

test("bulk order gets ten percent off", () => {
  assert.equal(lineTotal({ unitCents: 1000, qty: 10 }), 9000);
});
