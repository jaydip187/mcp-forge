import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { DOCS, redirectFor } from "./docs-map.mjs";
import { articleOf, buildIndex } from "./build-docs-index.mjs";
import { searchDocs } from "../js/closest.js";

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

test("the search index matches the articles, including code and deep links", () => {
  const index = JSON.parse(readFileSync(join(docsDir, "search-index.json"), "utf8"));
  const articles = pages.map((p) => ({
    ...p, html: articleOf(readFileSync(join(docsDir, p.path), "utf8")),
  }));
  assert.deepEqual(index, buildIndex(articles));
  assert.equal(searchDocs(index, "env:LIBRARY_TOKEN")[0].path, "tutorials/build-a-library-server.html#workspace");
  assert.equal(searchDocs(index, "subject_audience")[0].path, "hosted/passing-the-person-upstream.html#exchange-config");
});

test("local article links, anchors, assets and sidebar destinations resolve", () => {
  const files = new Map();
  for (const path of ["index.html", ...pages.map((p) => p.path)]) {
    const file = join(docsDir, path);
    const html = readFileSync(file, "utf8");
    const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map((m) => m[1]);
    assert.equal(ids.length, new Set(ids).size, path + ": duplicate id");
    files.set(file, { html, ids });
  }
  for (const [file, { html }] of files) {
    const nav = html.match(/<nav class="dside"[^>]*>([\s\S]*?)<\/nav>/)[1];
    const links = [...nav.matchAll(/href="([^"]+)"/g)].map((m) => resolve(dirname(file), m[1]));
    assert.deepEqual(links, pages.map((p) => join(docsDir, p.path)), file);
    for (const [, url] of html.matchAll(/(?:href|src)="([^"]+)"/g)) {
      if (/^(https?:|mailto:)/.test(url)) continue;
      const [path, hash] = url.split("#");
      const target = path ? resolve(dirname(file), path) : file;
      assert.ok(existsSync(target), file + " → " + url);
      if (hash && files.has(target)) {
        assert.ok(files.get(target).ids.includes(hash), file + " → " + url);
      }
    }
  }
});

test("the operator reference covers every operation in the dashboard spec", () => {
  const spec = JSON.parse(readFileSync(join(docsDir, "../../crates/server/src/hosted/openapi.json"), "utf8"));
  const html = articleOf(readFileSync(join(docsDir, "hosted/operator-endpoints.html"), "utf8"));
  const ids = [...html.matchAll(/<details class="endpoint" id="op-([^"]+)"/g)].map(m => m[1]);
  const expected = Object.values(spec.paths).flatMap(item => Object.values(item).map(o => o.operationId));
  assert.deepEqual(ids.sort(), expected.sort());
});
