// Builds docs/search-index.json from the generated pages: each page's title,
// its h2/h3 headings and the opening 300 characters of its text.
// Run by hand after the docs change: node site/scripts/build-docs-index.mjs

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { ORDER } from "./docs-map.mjs";

const decode = (s) =>
  s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&nbsp;/g, " ").replace(/&amp;/g, "&");
const strip = (html) => decode(html.replace(/<[^>]+>/g, "")).replace(/\s+/g, " ").trim();

export function buildIndex(pages) {
  return pages.map(({ path, title, html }) => {
    const headings = [...html.matchAll(/<h[23][^>]*>([\s\S]*?)<\/h[23]>/g)].map((m) => strip(m[1]));
    const body = html.replace(/<h[23][^>]*>[\s\S]*?<\/h[23]>/g, " ").replace(/<pre[\s\S]*?<\/pre>/g, " ");
    return { path, title, headings, text: strip(body).slice(0, 300) };
  });
}

/** The article body of a generated page, between its markers. */
export function articleOf(page) {
  const m = page.match(/<!-- body -->([\s\S]*?)<!-- \/body -->/);
  if (!m) throw new Error("no <!-- body --> markers");
  return m[1];
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const docs = join(dirname(fileURLToPath(import.meta.url)), "..", "docs");
  const pages = ORDER.map((p) => ({ path: p.path, title: p.title, html: articleOf(readFileSync(join(docs, p.path), "utf8")) }));
  writeFileSync(join(docs, "search-index.json"), JSON.stringify(buildIndex(pages), null, 1) + "\n");
  console.log(`indexed ${pages.length} pages`);
}
