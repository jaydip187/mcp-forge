// docs/404.html: name the missing page and suggest the three closest ones.
import { closestPages } from "../js/closest.js";

const base = new URL("./", import.meta.url);
const missing = new URLSearchParams(location.search).get("from") || location.pathname;
const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

const shown = missing.replace(/^.*?\/docs\//, "/docs/");
for (const el of document.querySelectorAll("[data-missing]")) el.textContent = shown;
const crumb = document.querySelector(".darticle .crumb");
if (crumb) crumb.textContent = `Docs / ${shown.replace(/^\/docs\//, "").split("/").join(" / ")}`;

const index = await fetch(new URL("search-index.json", base)).then((r) => r.json());
const list = document.querySelector("[data-suggest]");
if (list) {
  list.innerHTML = closestPages(index, missing)
    .map((e) => `<li><a href="${new URL(e.path, base)}"><span>${esc(e.title)}</span><small>/docs/${esc(e.path.replace(/\.html$/, ""))}</small></a></li>`)
    .join("");
}
