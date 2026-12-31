import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { DOCS, redirectFor } from "./docs-map.mjs";
import { articleOf, buildIndex } from "./build-docs-index.mjs";
import { SEO, seoFor } from "./docs-seo.mjs";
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

test("docs have unique titles and descriptions within the editorial length limits", () => {
  const paths = ["index.html", "404.html", ...pages.map((p) => p.path)];
  assert.deepEqual(Object.keys(SEO).sort(), [...paths].sort());
  const all = paths.map((path) => ({ path, ...seoFor(path) }));
  assert.equal(new Set(all.map((s) => s.title)).size, all.length);
  assert.equal(new Set(all.map((s) => s.description)).size, all.length);
  for (const { path, title, description } of all) {
    assert.ok(title.length <= 65, `${path}: title is ${title.length} characters`);
    assert.ok(description.length >= 80 && description.length <= 160, `${path}: description is ${description.length} characters`);
    assert.match(description, /[.?]$/, path);
  }
});

test("the pages carry their search title, description and structured data", () => {
  const unesc = (s) => s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&amp;/g, "&");
  for (const path of ["index.html", ...pages.map((p) => p.path)]) {
    const html = readFileSync(join(docsDir, path), "utf8");
    const { title, description } = seoFor(path);
    assert.equal(unesc(html.match(/<title>([^<]*)</)[1]), title, path);
    assert.equal(unesc(html.match(/name="description" content="([^"]*)"/)[1]), description, path);
    assert.equal(unesc(html.match(/property="og:description" content="([^"]*)"/)[1]), description, path);
    const data = JSON.parse(html.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/)[1]);
    const canonical = html.match(/rel="canonical" href="([^"]*)"/)[1];
    assert.equal(data["@graph"][0].url, canonical, path);
    assert.equal(data["@graph"][1].itemListElement.at(-1).item, canonical, path);
  }
});

const siteRoot = "https://jaydip187.github.io/mcp-forge/";
const home = readFileSync(join(docsDir, "../index.html"), "utf8");

test("the sitemap lists every canonical public page once and excludes error pages", () => {
  const xml = readFileSync(join(docsDir, "../sitemap.xml"), "utf8");
  const urls = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  const paths = ["", "docs/", ...pages.map((p) => "docs/" + p.path)];
  assert.deepEqual(urls.sort(), paths.map((path) => siteRoot + path).sort());
  for (const path of paths) {
    const file = path.endsWith(".html") ? path : path + "index.html";
    const html = readFileSync(join(docsDir, "..", file), "utf8");
    assert.ok(html.includes(`rel="canonical" href="${siteRoot + path}"`), file);
    assert.ok(html.includes(`property="og:url" content="${siteRoot + path}"`), file);
    assert.doesNotMatch(html, /<meta[^>]*noindex/i, file);
  }
  for (const path of ["404.html", "docs/404.html"]) {
    assert.match(readFileSync(join(docsDir, "..", path), "utf8"), /name="robots" content="noindex"/);
  }
});

test("homepage previews match the page and FAQ structured data matches visible answers", () => {
  const title = home.match(/<title>([^<]+)<\/title>/)[1];
  const description = home.match(/name="description" content="([^"]+)"/)[1];
  for (const prefix of ["og", "twitter"]) {
    assert.ok(home.includes(`"${prefix}:title" content="${title}"`));
    assert.ok(home.includes(`"${prefix}:description" content="${description}"`));
  }
  const graph = JSON.parse(home.match(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/)[1])["@graph"];
  assert.equal(graph.find((item) => item["@type"] === "SoftwareApplication").url, siteRoot);
  const faq = graph.find((item) => item["@type"] === "FAQPage");
  const plain = (s) => s.replace(/<[^>]*>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
  const section = home.match(/<section id="faq"[\s\S]*?<\/section>/)[0];
  const visible = [...section.matchAll(/<summary>(.*?)<\/summary>\s*<p>(.*?)<\/p>/gs)];
  assert.deepEqual(faq.mainEntity.map((q) => [q.name, q.acceptedAnswer.text]),
    visible.map(([, q, a]) => [plain(q), plain(a)]));
});

test("homepage guides resolve to documentation and are linked from the README", () => {
  const readme = readFileSync(join(docsDir, "../../README.md"), "utf8");
  const guides = home.match(/<nav id="guides"[\s\S]*?<\/nav>/)[0];
  const links = [...guides.matchAll(/href="docs\/([^"]+)"/g)].map((m) => m[1]);
  assert.ok(new Set(links).size >= 6);
  for (const link of links) {
    const [path, id] = link.split("#");
    assert.ok(pages.some((p) => p.path === path), path);
    if (id) assert.ok(readFileSync(join(docsDir, path), "utf8").includes(`id="${id}"`), link);
    assert.ok(readme.includes(`(${siteRoot}docs/${link})`), link);
  }
});

test("each example has a named download, import command and test console screenshot", () => {
  const library = articleOf(readFileSync(join(docsDir, "tutorials/example-library.html"), "utf8"));
  const slugs = readdirSync(join(docsDir, "../examples"), { withFileTypes: true })
    .filter((entry) => entry.isDirectory()).map((entry) => entry.name);
  const links = [...library.matchAll(/href="\.\.\/\.\.\/examples\/([^/]+)\/tools.yaml" download="([^"]+)"/g)];
  assert.deepEqual(links.map((m) => m[1]).sort(), slugs.sort());
  for (const [, slug, filename] of links) {
    assert.equal(filename, slug + ".yaml");
    assert.ok(library.includes(`mcp-forge import --project ${slug} ${filename}`));
    assert.ok(library.includes(`src="../../examples/${slug}/console.png"`));
  }
});

test("client snippets use the imported project's URL and a client-side key reference", () => {
  const read = (name) => articleOf(readFileSync(join(docsDir, "clients", name + ".html"), "utf8"));
  const config = (html) => JSON.parse(html.match(/<pre class="code"><code>(\{[\s\S]*?\})<\/code>/)[1]);
  for (const name of ["cursor", "codex", "vs-code"]) {
    const html = read(name);
    const [, slug, file] = html.match(/mcp-forge import --project ([\w-]+) ([\w-]+\.yaml)/);
    const url = "http://127.0.0.1:7410/mcp/" + slug;
    assert.ok(html.includes(`href="../../examples/${slug}/tools.yaml" download="${file}"`), name);
    if (name === "codex") {
      assert.ok(html.includes(`--url ${url} --bearer-token-env-var FORGE_CODEX_KEY`));
    } else if (name === "cursor") {
      const server = config(html).mcpServers.orders;
      assert.equal(server.url, url);
      assert.equal(server.headers.Authorization, "Bearer ${env:FORGE_CURSOR_KEY}");
    } else {
      const { inputs, servers } = config(html);
      assert.equal(servers.inventory.type, "http");
      assert.equal(servers.inventory.url, url);
      assert.equal(inputs[0].password, true);
      assert.equal(servers.inventory.headers.Authorization, "Bearer ${input:" + inputs[0].id + "}");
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
