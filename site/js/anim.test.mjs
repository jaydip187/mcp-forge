import { test } from "node:test";
import assert from "node:assert/strict";

// Importing must not touch the DOM: node has none, so a stray access throws here.
const { flowPath } = await import("./flow-lines.js");
const { pickLit } = await import("./section-dots.js");

test("flowPath draws the hero's first wire", () => {
  assert.equal(flowPath(0, 1400), "M-80 655 C 300 690, 600 600, 860 380 S 1200 40, 1480 -40");
});

test("flowPath spreads later wires", () => {
  assert.equal(flowPath(1, 1400), "M-80 725 C 300 720, 600 570, 860 340 S 1200 100, 1480 70");
});

test("pickLit lights a fixed share of distinct dots", () => {
  let seed = 7;
  const seeded = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);
  const lit = pickLit(1000, 0.03, seeded);
  assert.equal(lit.length, 30);
  assert.equal(new Set(lit).size, 30);
  assert.ok(lit.every((i) => Number.isInteger(i) && i >= 0 && i < 1000));
});

test("pickLit on an empty field lights nothing", () => {
  assert.deepEqual(pickLit(0, 0.03, Math.random), []);
});

test("every section background on the home page exists, and no two sections share one", async () => {
  const { KINDS } = await import("./section-bgs.js");
  const { readFileSync } = await import("node:fs");
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  const used = [...html.matchAll(/data-bg="([a-z]+)"/g)].map((m) => m[1]);
  assert.equal(used.length, 14);
  assert.equal(new Set(used).size, used.length, "a background is used twice");
  for (const k of used) assert.ok(KINDS.includes(k), `unknown background ${k}`);
});
