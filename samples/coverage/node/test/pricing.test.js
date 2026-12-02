import { test } from "node:test";
import assert from "node:assert/strict";
import { lineTotal } from "../src/pricing.js";

test("small order pays full price", () => {
  assert.equal(lineTotal(1000, 3), 3000);
});

test("bulk order gets ten percent off", () => {
  assert.equal(lineTotal(1000, 10), 9000);
});
