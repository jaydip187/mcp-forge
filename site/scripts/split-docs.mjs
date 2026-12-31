// Splits the old one-page guide (docs/index.html) into one page per topic,
// and writes every page from one template. Run once to split:
//   node site/scripts/split-docs.mjs
// and after changing the template, to rewrite only the frame of each page:
//   node site/scripts/split-docs.mjs --template-only
// Then rebuild the search index: node site/scripts/build-docs-index.mjs

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { DOCS, ID_TO_PATH, ORDER, kebab } from "./docs-map.mjs";
import { articleOf } from "./build-docs-index.mjs";
import { seoFor } from "./docs-seo.mjs";

const SITE = "https://jaydip187.github.io/mcp-forge";
const docs = join(dirname(fileURLToPath(import.meta.url)), "..", "docs");
const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const VERSION = "0.7.0";

// ---- the split -------------------------------------------------------------

/** Rewrite links in a section of the old page so they work from docs/<group>/<page>.html. */
function relink(html, ownPath) {
  return html.replace(/\b(href|src)="([^"]*)"/g, (all, attr, url) => {
    if (url.startsWith("#")) {
      const id = url.slice(1);
      const target = ID_TO_PATH[id];
      if (!target) return all;
      return target === ownPath ? all : `${attr}="../${target}"`;
    }
    if (/^([a-z]+:|\/|data:)/i.test(url)) return all;
    return `${attr}="../${url}"`;
  });
}

/** h3s get ids, for "On this page". */
function anchorHeadings(html) {
  const seen = new Set();
  return html.replace(/<h3(?![^>]*\bid=)([^>]*)>([\s\S]*?)<\/h3>/g, (_, attrs, inner) => {
    let id = kebab(inner.replace(/<[^>]+>/g, ""));
    while (seen.has(id)) id += "-2";
    seen.add(id);
    return `<h3 id="${id}"${attrs}>${inner}</h3>`;
  });
}

function splitOldGuide() {
  const old = readFileSync(join(docs, "index.html"), "utf8");
  const bodies = new Map();
  for (const page of ORDER) {
    const parts = page.ids.map((id) => {
      const m = old.match(new RegExp(`<section id="${id}">([\\s\\S]*?)\\n</section>`));
      if (!m) throw new Error(`no section ${id}`);
      const inner = m[1].replace(/^\s*<h2>[\s\S]*?<\/h2>\n?/, "");
      return `<section id="${id}">${anchorHeadings(relink(inner, page.path))}\n</section>`;
    });
    bodies.set(page.path, `\n${parts.join("\n\n")}\n`);
  }
  return bodies;
}

// ---- the frame -------------------------------------------------------------

const ICON = {
  logo: `<svg viewBox="0 0 32 32" width="24" height="24" aria-hidden="true"><rect width="32" height="32" rx="7" fill="currentColor"/><path d="M9 22V10l7 7 7-7v12" fill="none" stroke="var(--bg)" stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/></svg>`,
  moon: `<svg class="i-moon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z"/></svg>`,
  sun: `<svg class="i-sun" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/></svg>`,
  search: `<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>`,
  menu: `<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M4 7h16M4 12h16M4 17h16"/></svg>`,
};

function sidebar(root, activePath) {
  return DOCS.map(
    (g) => `    <p class="side-group">${esc(g.group)}</p>
    <ul>
${g.pages
  .map((p) => `      <li><a href="${root}${p.path}"${p.path === activePath ? ' aria-current="page"' : ""}>${esc(p.title)}</a></li>`)
  .join("\n")}
    </ul>`,
  ).join("\n");
}

function onThisPage(body) {
  const items = [...body.matchAll(/<h3 id="([^"]+)"[^>]*>([\s\S]*?)<\/h3>/g)].map(
    (m) => `      <li><a href="#${m[1]}">${m[2].replace(/<[^>]+>/g, "")}</a></li>`,
  );
  if (!items.length) return "";
  return `  <nav class="otp" aria-label="On this page">
    <p>On this page</p>
    <ol>
${items.join("\n")}
    </ol>
  </nav>`;
}

function pager(root, i) {
  const prev = ORDER[i - 1];
  const next = ORDER[i + 1];
  const card = (p, dir) =>
    p
      ? `<a class="pager-${dir}" href="${root}${p.path}"><span>${dir === "prev" ? "← Previous" : "Next →"}</span>${esc(p.title)}</a>`
      : "<span></span>";
  return `<nav class="pager" aria-label="Previous and next">${card(prev, "prev")}${card(next, "next")}</nav>`;
}

/** Structured data: what the page is, and where it sits (Home › Docs › page). */
function jsonLd({ url, title, seo, article }) {
  const crumbs = [["mcp-forge", `${SITE}/`], ["Docs", `${SITE}/docs/`], ...(article ? [[title, url]] : [])];
  const graph = [
    {
      "@type": article ? "TechArticle" : "CollectionPage",
      ...(article ? { headline: seo.title } : { name: seo.title }),
      description: seo.description,
      url,
      image: `${SITE}/og.png`,
      inLanguage: "en",
      isPartOf: { "@type": "WebSite", name: "mcp-forge", url: `${SITE}/` },
    },
    {
      "@type": "BreadcrumbList",
      itemListElement: crumbs.map(([name, item], n) => ({ "@type": "ListItem", position: n + 1, name, item })),
    },
  ];
  // A "<" in the data must not be able to close the script element.
  return JSON.stringify({ "@context": "https://schema.org", "@graph": graph }).replace(/</g, "\\u003c");
}

/** One whole page. `root` is the way back to docs/ ("../" for topic pages). */
export function frame({ root, path, title, group, body, extraHead = "" }) {
  const url = `${SITE}/docs/${path === "index.html" ? "" : path}`;
  const i = ORDER.findIndex((p) => p.path === path);
  const seo = seoFor(path);
  const structured = path === "404.html" ? "" : `\n<script type="application/ld+json">${jsonLd({ url, title, seo, article: i >= 0 })}</script>`;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(seo.title)}</title>
<meta name="description" content="${esc(seo.description)}">
<link rel="canonical" href="${url}">
<meta name="theme-color" content="#171815">
<link rel="icon" href="${root}../favicon.svg" type="image/svg+xml">
<meta property="og:type" content="article">
<meta property="og:site_name" content="mcp-forge">
<meta property="og:title" content="${esc(seo.title)}">
<meta property="og:description" content="${esc(seo.description)}">
<meta property="og:url" content="${url}">
<meta property="og:image" content="${SITE}/og.png">
<meta name="twitter:card" content="summary_large_image">${structured}
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Bricolage+Grotesque:opsz,wght@12..96,400..800&family=IBM+Plex+Mono:wght@400;500;600;700&family=IBM+Plex+Sans:wght@400;500;600;700&display=swap">
<link rel="stylesheet" href="${root}../style.css">
<link rel="stylesheet" href="${root}docs.css">
<script>(function(d){d.classList.add("js");var t;try{t=localStorage.getItem("theme")}catch(e){}d.dataset.theme=t==="light"?"light":"dark"})(document.documentElement)</script>${extraHead}
</head>
<body class="docs" data-root="${root}">
<a class="skip" href="#main">Skip to content</a>

<header class="dtop">
  <a class="brand" href="${root}../" aria-label="mcp-forge home">${ICON.logo}mcp-forge</a>
  <a class="dtop-docs" href="${root}">docs</a>
  <button class="dsearch-open" type="button" aria-haspopup="dialog">${ICON.search}<span>Search the docs</span><kbd>Ctrl K</kbd></button>
  <nav class="dtop-links" aria-label="Site">
    <a href="${root}../">Home</a>
    <a href="https://github.com/jaydip187/mcp-forge">GitHub</a>
  </nav>
  <button class="theme-toggle icon-btn" type="button" aria-label="Switch theme">${ICON.moon}${ICON.sun}</button>
  <button class="dside-open icon-btn" type="button" aria-label="Open the contents" aria-controls="dside" aria-expanded="false">${ICON.menu}</button>
</header>

<div class="dlayout">
  <nav class="dside" id="dside" aria-label="Docs">
${sidebar(root, path)}
  </nav>

  <main id="main" class="doc darticle">
    <p class="crumb">${esc(group)}</p>
    <h1>${esc(title)}</h1>
<!-- body -->${body}<!-- /body -->
    ${i >= 0 ? pager(root, i) : ""}
    <footer class="dfoot">
      <p>mcp-forge ${VERSION}. Licensed MIT or Apache-2.0.</p>
      <p><a href="https://github.com/jaydip187/mcp-forge/issues">Report an issue with this page</a></p>
    </footer>
  </main>

${i >= 0 ? onThisPage(body) : ""}
</div>
<script src="${root}../site.js" defer></script>
${body.includes('class="auth-flow"') ? `<script src="${root}auth-flow.js" type="module"></script>\n` : ""}<script src="${root}docs.js" type="module"></script>
</body>
</html>
`;
}

function landingBody() {
  return `
<p class="lede">Give an AI app tools to call and documents to read. Start with a local project, or open a workspace your team already runs.</p>
<ol class="guide-paths">
  <li><a href="introduction/platform-overview.html"><strong>New to MCP?</strong>Meet the builder, projects and clients</a></li>
  <li><a href="tutorials/build-a-library-server.html"><strong>Build your first server</strong>From two local requests to a working app</a></li>
  <li><a href="tutorials/start-a-hosted-workspace.html"><strong>Run a hosted service</strong>Set up Postgres and onboard a tenant</a></li>
  <li><a href="hosted/portal.html"><strong>Joining a team?</strong>Open your portal and connect an app</a></li>
</ol>
<p>Search the full guide with <kbd>Ctrl K</kbd>, <kbd>⌘ K</kbd> or <kbd>/</kbd>. Select a screenshot to open the original at full size.</p>
${DOCS.map(
  (g) => `<section class="dgroup">
  <h2>${esc(g.group)}</h2>
  <ul class="dcards">
${g.pages.map((p) => `    <li><a href="${p.path}">${esc(p.title)}</a></li>`).join("\n")}
  </ul>
</section>`,
).join("\n")}
`;
}

function redirectScript() {
  return `// Generated by site/scripts/split-docs.mjs from docs-map.mjs: do not edit.
// The guide used to be one page; old links like docs/#hosted-signin land on
// docs/index.html, and this sends them on to the page that now holds them.
const ID_TO_PATH = ${JSON.stringify(ID_TO_PATH, null, 2)};

/** The page an old \`docs/#id\` link now lives on, relative to docs/; null if none. */
export function redirectFor(hash) {
  const id = (hash || "").replace(/^#/, "");
  return Object.hasOwn(ID_TO_PATH, id) ? ID_TO_PATH[id] : null;
}

if (typeof location !== "undefined") {
  const to = redirectFor(location.hash);
  if (to) location.replace(to);
}
`;
}

function notFoundBody() {
  return `
<p>There's no docs page at <code data-missing>this address</code>. These pages have similar names:</p>
<ul class="sugg" data-suggest>
${ORDER.slice(0, 3).map((p) => `  <li><a href="${p.path}"><span>${esc(p.title)}</span><small>/docs/${p.path.replace(/\.html$/, "")}</small></a></li>`).join("\n")}
</ul>
<p class="callout">Followed a link from somewhere else? <a href="https://github.com/jaydip187/mcp-forge/issues">Tell us on GitHub</a> so we can fix it.</p>
`;
}

function sitemap() {
  const urls = ["", "docs/", ...ORDER.map((p) => `docs/${p.path}`)];
  return `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${urls.map((u) => `  <url>\n    <loc>${SITE}/${u}</loc>\n  </url>`).join("\n")}
</urlset>
`;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const templateOnly = process.argv.includes("--template-only");
  const bodies = templateOnly
    ? new Map(ORDER.map((p) => [p.path, articleOf(readFileSync(join(docs, p.path), "utf8"))]))
    : splitOldGuide();
  for (const p of ORDER) {
    mkdirSync(join(docs, dirname(p.path)), { recursive: true });
    writeFileSync(join(docs, p.path), frame({ root: "../", path: p.path, title: p.title, group: p.group, body: bodies.get(p.path) }));
  }
  writeFileSync(
    join(docs, "index.html"),
    frame({ root: "", path: "index.html", title: "Guide", group: "Docs", body: landingBody(), extraHead: '\n<script src="redirect.js" type="module"></script>' }),
  );
  writeFileSync(join(docs, "redirect.js"), redirectScript());
  // The docs' own not-found page; site/404.html sends missing /docs/ paths here.
  writeFileSync(
    join(docs, "404.html"),
    frame({
      root: "/mcp-forge/docs/", path: "404.html", title: "We couldn't find that page", group: "Docs", body: notFoundBody(),
      extraHead: '\n<meta name="robots" content="noindex">\n<script src="/mcp-forge/docs/not-found.js" type="module"></script>',
    }),
  );
  writeFileSync(join(docs, "..", "sitemap.xml"), sitemap());
  console.log(`wrote ${ORDER.length} pages, the landing page, redirect.js and the sitemap`);
}
