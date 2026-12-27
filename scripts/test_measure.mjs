// Run with node --test scripts/test_measure.mjs. No browser or npm install is required.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

const page = readFileSync(new URL("../docs/measure.html", import.meta.url), "utf8");
const source = page.match(/<script id="math">([\s\S]*?)<\/script>/);
assert.ok(source, "measurement logic must be present in the standalone file");
const { durations, stats, validate, csv } = runInNewContext(
  source[1] + "\n({ durations, stats, validate, csv })"
);

test("use capture rate even for slow-motion playback", () => {
  assert.deepEqual([...durations([6, 12, 15], 60)], [100, 50, 150]);
  assert.deepEqual([...durations([6, 12, 15], 240)], [25, 12.5, 37.5]);
});

test("total is computed before rounding the components", () => {
  const times = durations([10, 11, 12], 60);
  assert.equal(times[2].toFixed(2), "33.33");
  assert.equal(durations([10, 10, 10], 60)[2], 0);
});

test("reject missing, out-of-order or duplicate marks", () => {
  const records = [{ marks: [6, 12, 15] }];
  for (const m of [[null, 4, 9], [1, null, 9], [9, 1, 10], [2, 8, 3], [6, 12, 15]]) {
    assert.notEqual(validate(m, true, records), "");
  }
  assert.equal(validate([0, 0, 1], true, records), "");
});

test("failure only requires the input frame and cannot duplicate a previous click", () => {
  const m = [0, null, null];
  assert.equal(validate(m, false, []), "");
  assert.notEqual(validate(m, false, [{ marks: m }]), "");
  assert.notEqual(validate([null, null, null], false, []), "");
});

test("nearest-rank percentiles, including odd, even and empty batches", () => {
  assert.deepEqual([...stats([])], ["—", "—", "—"]);
  assert.deepEqual([...stats([8, 20, 1])], ["8.00", "20.00", "20.00"]);
  const descending = Array.from({ length: 100 }, (_, i) => 100 - i);
  assert.deepEqual([...stats(descending)], ["50.00", "95.00", "100.00"]);
  assert.equal(descending[0], 100);
});

test("CSV keeps raw frame numbers and leaves unverified times empty", () => {
  const text = csv([
    { marks: [6, 12, 15], capture: 240, rate: 60, result: "命中", ms: [25, 12.5, 37.5] },
    { marks: [60, null, null], capture: 240, rate: 60, result: "误点", ms: null }
  ]);
  const lines = text.trimEnd().split("\r\n");
  assert.ok(text.startsWith("\ufeff"));
  assert.ok(lines.every(line => line.split(",").length === 10));
  assert.equal(lines[1], "1,命中,240,60,6,12,15,25.000,12.500,37.500");
  assert.equal(lines[2], "2,误点,240,60,60,,,,,");
});
