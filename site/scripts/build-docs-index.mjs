// Index all article text, including examples. Store section offsets for deep links.
// Run by hand after the docs change: node site/scripts/build-docs-index.mjs

import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { ORDER } from "./docs-map.mjs";

const decode = (s) =>
  s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&nbsp;/g, " ").replace(/&amp;/g, "&");
const strip = (html) => decode(html.replace(/<[^>]+>/g, " ")).replace(/&#x27;/g, "'").replace(/\s+/g, " ").trim();

export function buildIndex(pages) {
  return pages.map(({ path, title, html }) => {
    const headings = [];
    const sections = [];
    const chunks = html.split(/(?=<h[23]\b|<details class="endpoint")/);
    let text = "";
    for (const chunk of chunks) {
      const heading = chunk.match(/^<h[23]\b([^>]*)>([\s\S]*?)<\/h[23]>/)
        ?? chunk.match(/^<details class="endpoint"([^>]*)>\s*<summary>([\s\S]*?)<\/summary>/);
      if (heading) {
        headings.push(strip(heading[2]));
        const id = heading[1].match(/\bid="([^"]+)"/)?.[1];
        if (id) sections.push({ id, start: text.length, heading: headings.length - 1 });
      }
      text += strip(chunk) + " ";
    }
    return { path, title, headings, sections, text: text.trim() };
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
