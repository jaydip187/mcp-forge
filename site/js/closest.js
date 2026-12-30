// Docs search and "did you mean" over docs/search-index.json.
// Entries are { path, title, headings, text }.

const words = (s) => s.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 1);

/** Up to 8 entries for `q`: title matches first, then headings, then text. */
export function searchDocs(index, q) {
  const needle = q.trim().toLowerCase();
  if (!needle) return [];
  const scored = [];
  const terms = words(needle);
  index.forEach((e, i) => {
    const body = e.text.toLowerCase();
    const heading = e.headings.findIndex((h) => h.toLowerCase().includes(needle));
    const offset = body.indexOf(needle);
    let score = 0;
    if (e.title.toLowerCase().includes(needle)) score = 4;
    else if (heading >= 0) score = 3;
    else if (offset >= 0) score = 2;
    else if (terms.length > 1 && terms.every((term) => body.includes(term))) score = 1;
    if (!score) return;
    const section = score === 3 ? e.sections?.find((s) => s.heading === heading)
      : score === 2 ? e.sections?.findLast((s) => s.start <= offset) : null;
    const start = Math.max(0, offset - 32);
    const hint = score === 2 ? (start ? "…" : "") + e.text.slice(start, start + 105) + "…"
      : heading >= 0 ? e.headings[heading] : e.headings.slice(0, 3).join(" · ");
    scored.push({ e: { ...e, hint, path: section ? e.path + "#" + section.id : e.path }, score, i });
  });
  return scored.sort((a, b) => b.score - a.score || a.i - b.i).slice(0, 8).map((s) => s.e);
}

/** Two words match when equal, or when they share their first 4 letters ("hosting", "hosted"). */
const near = (a, b) => a === b || (a.length >= 4 && b.length >= 4 && a.slice(0, 4) === b.slice(0, 4));

/** The `n` pages whose title, headings, path and text best overlap the missing path's words. */
export function closestPages(index, missingPath, n = 3) {
  const parts = missingPath.split("/").filter(Boolean);
  const docsAt = parts.indexOf("docs");
  const wanted = words(parts.slice(docsAt + 1).join(" ").replace(/\.html$/, ""));
  const scored = index.map((e, i) => {
    const title = words(e.title);
    const heads = words(e.headings.join(" "));
    const path = words(e.path.replace(/\.html$/, ""));
    const text = words(e.text);
    let score = 0;
    for (const w of wanted) {
      if (title.some((t) => near(t, w))) score += 3;
      if (heads.some((t) => near(t, w))) score += 2;
      if (path.some((t) => near(t, w))) score += 1;
      if (text.includes(w)) score += 1;
    }
    return { e, score, i };
  });
  return scored.sort((a, b) => b.score - a.score || a.i - b.i).slice(0, n).map((s) => s.e);
}
