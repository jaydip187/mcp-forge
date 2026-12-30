// The docs' behaviour: the search dialog (Ctrl K or /), the sidebar drawer on
// phones, and the "On this page" highlight. The 404 page loads it too, for
// search. Without it every page still reads and links normally.

import { searchDocs } from "../js/closest.js";

const base = new URL("./", import.meta.url);
// A search result or bookmark can name a collapsed API operation.
function openEndpoint() {
  const target = document.getElementById(location.hash.slice(1));
  if (target?.matches("details.endpoint")) {
    target.open = true;
    target.scrollIntoView({ block: "start" });
  }
}
openEndpoint();
addEventListener("hashchange", openEndpoint);
const POPULAR = ["Installation", "SQL", "Approvals", "Sign-in"];
let index = null;
const loadIndex = () => (index ??= fetch(new URL("search-index.json", base)).then((r) => {
  if (!r.ok) throw new Error("Search index unavailable");
  return r.json();
}).catch((error) => {
  index = null;
  throw error;
}));
const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

function buildDialog() {
  const dialog = document.createElement("dialog");
  dialog.className = "dsearch";
  dialog.setAttribute("aria-label", "Search the docs");
  dialog.innerHTML = `<form method="dialog">
  <label class="dsearch-q"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
    <input type="search" placeholder="Search the docs" autocomplete="off" spellcheck="false" aria-label="Search the docs" role="combobox" aria-expanded="true" aria-controls="dsearch-results"><kbd>Esc</kbd></label>
  <ul id="dsearch-results" role="listbox" aria-label="Results"></ul>
  <div class="dsearch-empty" hidden><b></b><p>Check the spelling, or try one of these topics.</p><div class="chips">${POPULAR.map((t) => `<button type="button">${t}</button>`).join("")}</div></div>
  <p class="dsearch-foot"><span>↑↓ to move</span><span>↵ to open</span><span>Esc to close</span></p>
</form>`;
  document.body.append(dialog);
  const input = dialog.querySelector("input");
  const list = dialog.querySelector("ul");
  const empty = dialog.querySelector(".dsearch-empty");
  let active = 0;

  const select = (i) => {
    const links = [...list.querySelectorAll("a")];
    if (!links.length) return;
    active = (i + links.length) % links.length;
    links.forEach((a, k) => a.setAttribute("aria-selected", String(k === active)));
    links[active].scrollIntoView({ block: "nearest" });
    input.setAttribute("aria-activedescendant", links[active].id);
  };

  const render = async () => {
    const q = input.value;
    let results;
    try {
      results = searchDocs(await loadIndex(), q);
    } catch {
      list.hidden = true;
      list.replaceChildren();
      empty.hidden = false;
      empty.querySelector("b").textContent = "Search is unavailable. Check your connection and try again.";
      return;
    }
    if (q !== input.value) return;
    list.innerHTML = results
      .map((e, i) => `<li role="none"><a role="option" id="dsr-${i}" href="${new URL(e.path, base)}">${esc(e.title)}<small>${esc(e.hint || e.text.slice(0, 80))}</small></a></li>`)
      .join("");
    const none = q.trim() !== "" && !results.length;
    empty.hidden = !none;
    if (none) empty.querySelector("b").textContent = `No results for "${q.trim()}"`;
    list.hidden = !results.length;
    active = 0;
    select(0);
  };

  input.addEventListener("input", render);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") { e.preventDefault(); select(active + 1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); select(active - 1); }
    else if (e.key === "Enter") {
      e.preventDefault();
      const a = list.querySelectorAll("a")[active];
      if (a) { dialog.close(); location.href = a.href; }
    }
  });
  list.addEventListener("click", (e) => { if (e.target.closest("a")) dialog.close(); });
  empty.addEventListener("click", (e) => {
    const chip = e.target.closest("button");
    if (!chip) return;
    input.value = chip.textContent;
    render();
    input.focus();
  });
  dialog.addEventListener("click", (e) => { if (e.target === dialog) dialog.close(); });
  return {
    open() {
      if (!dialog.open) dialog.showModal();
      input.select();
      render();
    },
  };
}

let search = null;
const openSearch = () => (search ??= buildDialog()).open();
for (const b of document.querySelectorAll(".dsearch-open")) b.addEventListener("click", openSearch);
addEventListener("keydown", (e) => {
  const typing = e.target.closest?.("input, textarea, [contenteditable]");
  if ((e.key === "k" && (e.ctrlKey || e.metaKey)) || (e.key === "/" && !typing)) {
    e.preventDefault();
    openSearch();
  }
});

// The sidebar is a drawer on phones.
const side = document.getElementById("dside");
const toggle = document.querySelector(".dside-open");
if (side && toggle) {
  const set = (open) => { side.classList.toggle("open", open); toggle.setAttribute("aria-expanded", String(open)); };
  toggle.addEventListener("click", () => set(!side.classList.contains("open")));
  addEventListener("keydown", (e) => { if (e.key === "Escape") set(false); });
  side.addEventListener("click", (e) => { if (e.target.closest("a")) set(false); });
  // Bring the current page into the sidebar's view, without scrolling the page.
  const current = side.querySelector('[aria-current="page"]');
  if (current) side.scrollTop = current.offsetTop - side.clientHeight / 2;
}

// "On this page": mark the heading being read.
const otp = [...document.querySelectorAll('.otp a[href^="#"]')];
if (otp.length) {
  const heads = otp.map((a) => document.getElementById(a.hash.slice(1))).filter(Boolean);
  const mark = () => {
    let current = heads[0];
    for (const h of heads) if (h.getBoundingClientRect().top < 120) current = h;
    otp.forEach((a) => a.classList.toggle("on", a.hash === `#${current?.id}`));
  };
  addEventListener("scroll", mark, { passive: true });
  mark();
}
