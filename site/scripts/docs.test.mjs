import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { DOCS, redirectFor } from "./docs-map.mjs";
import { buildIndex } from "./build-docs-index.mjs";

const docsDir = join(dirname(fileURLToPath(import.meta.url)), "..", "docs");
const IDS = "first-run ui http-tool openapi secrets graphql sql agent-sql writes nosql context chains quality approvals calls connect large-apis yaml team hosted hosted-tenants hosted-people hosted-my-projects hosted-templates hosted-signin hosted-upstream hosted-portal hosted-whitelabel hosted-ops cli troubleshooting".split(" ");
const pages = DOCS.flatMap((g) => g.pages);

test("every old section lands on exactly one page", () => {
  assert.equal(IDS.length, 31);
  for (const id of IDS) assert.equal(pages.filter((p) => p.ids.includes(id)).length, 1, id);
  assert.deepEqual(pages.flatMap((p) => p.ids).sort(), [...IDS].sort());
});

test("old anchors redirect to their page", () => {
  assert.equal(redirectFor("#hosted-signin"), "hosted/sign-in.html");
  assert.equal(redirectFor("#first-run"), "introduction/installation.html");
  assert.equal(redirectFor("#nope"), null);
  assert.equal(redirectFor(""), null);
});

test("the browser copy of the map agrees", async () => {
  const { redirectFor: browser } = await import("../docs/redirect.js");
  for (const id of IDS) assert.equal(browser(`#${id}`), redirectFor(`#${id}`), id);
});

test("the index keeps titles, headings and the opening text", () => {
  const [e] = buildIndex([{ path: "a.html", title: "A", html: "<h2>X</h2><p>hello <b>there</b></p>" }]);
  assert.deepEqual(e.headings, ["X"]);
  assert.match(e.text, /hello there/);
  assert.equal(e.path, "a.html");
  assert.equal(e.title, "A");
});

test("every page in the map exists, and so does the index", () => {
  for (const p of pages) assert.ok(existsSync(join(docsDir, p.path)), p.path);
  const index = JSON.parse(readFileSync(join(docsDir, "search-index.json"), "utf8"));
  assert.equal(index.length, pages.length);
});
