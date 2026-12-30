// Feature-card demonstrations. Each card gets a few extra decorative parts (all aria-hidden and out of
// flow), and `is-playing` runs its CSS sequence from cards.css. Without this file, or with reduced
// motion, the cards are exactly the plain ones.

// <fx-old> wraps text a card already has; <fx-new> is a decorative part added for the demonstration.
const part = (cls, html = "") => `<fx-new class="${cls}" aria-hidden="true">${html}</fx-new>`;
const add = (card, sel, html) => {
  const el = card.querySelector(sel);
  el.insertAdjacentHTML("beforeend", html);
  return el;
};
// Wrap an element's own content so it can hide while something else shows in its place.
const wrap = (el, cls = "") => {
  const old = document.createElement("fx-old");
  if (cls) old.className = cls;
  old.append(...el.childNodes);
  el.append(old);
  return old;
};
const swap = (card, sel, html) => {
  const el = card.querySelector(sel);
  wrap(el);
  el.classList.add("fx-host");
  el.insertAdjacentHTML("beforeend", html);
  return el;
};
const hand = part("hand");

const picture = {
  lighthouse: `<path fill="#cfe4df" d="M0 0h60v100H0z"/><path fill="#fff" d="M25 34h10v46H25z"/><path fill="#f2c55c" d="M24 26h12v9H24z"/><path fill="#17635a" d="M0 78h60v22H0z"/>`,
  hills: `<path fill="#ded5f2" d="M0 0h60v100H0z"/><circle cx="42" cy="30" r="9" fill="#fff"/><path fill="#9c86cf" d="M0 74 22 44 44 74z"/><path fill="#5a3ea6" d="M10 100 40 56 70 100zM0 84h60v16H0z"/>`,
  sun: `<path fill="#f8dccb" d="M0 0h60v100H0z"/><circle cx="30" cy="58" r="17" fill="#f0a04b"/><path fill="#a83c22" d="M0 60h60v40H0z"/><path fill="#fff" d="M18 68h24v2H18zM23 75h14v2H23z"/>`,
};
const brands = [
  ["Harborline", "#17635a", "lighthouse"],
  ["Larkspur", "#5a3ea6", "hills"],
  ["Emberly", "#a83c22", "sun"],
];

const scenes = {
  receipt(c) {
    add(c, ".story-art", part("ask", `<fx-t>customer_id <fx-t>integer</fx-t></fx-t><fx-t class="box"><fx-t class="val">42</fx-t></fx-t>`));
  },
  gate(c) {
    const [get, post] = c.querySelectorAll(".story-routes span");
    for (const [el, code] of [[get, "200"], [post, "201"]]) {
      wrap(el);
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part("status-no", code));
    }
    swap(c, "em", part("approved", "Approved") + hand);
    add(c, ".story-art", part("pip p1") + part("pip p2"));
  },
  schema(c) {
    const pre = c.querySelector("pre");
    const [root, orders, id, products, sku] = pre.textContent.split("\n");
    pre.classList.add("fx-host");
    pre.innerHTML = [root, orders, `<fx-old class="col">${id}</fx-old>`, products, `<fx-old class="col">${sku}</fx-old>`].join("\n")
      + part("hid h1", "├── payroll") + part("hid h2", "└── users")
      + part("tick tick-a", "✓ allowed") + part("tick tick-b", "✓ allowed");
  },
  template(c) {
    const top = c.querySelector(".story-fan > b");
    top.classList.add("fx-host");
    top.insertAdjacentHTML("beforeend", hand);
    c.querySelectorAll(".story-fan span").forEach((el, i) => {
      wrap(el);
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part("clone", "Support API") + part("own", ["key acme-••••", "key glob-••••"][i]));
    });
  },
  directory(c) {
    const [support, finance] = c.querySelectorAll("small");
    for (const el of [support, finance]) {
      wrap(el);
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part("tick", "✓"));
    }
    finance.insertAdjacentHTML("beforeend", part("sql", "<fx-t>run_sql</fx-t>") + part("no", "✕ not allowed"));
  },
  address(c) {
    swap(c, "small", part("base", "mcp.example.com/t/acme") + part("tick", "✓ verified") + part("load"));
    swap(c, "strong", part("original", "Sign in"));
  },
  wizard(c) {
    swap(c, "code", part("suffix", "_stats") + part("type-mark"));
    swap(c, "em", part("wait", "Checking with the server…") + part("good", "✓ This name is available."));
    add(c, ".story-field", part("next", "Next →"));
  },
  console(c) {
    const img = c.querySelector("img");
    const pan = document.createElement("fx-pan");
    img.before(pan);
    pan.append(img);
    pan.insertAdjacentHTML("beforeend", part("cover owner") + part("cover repo") + part("run", hand) + part("cover status") + part("cover line1") + part("cover line2"));
  },
  shape(c) {
    const pre = c.querySelector("pre");
    pre.classList.add("fx-host");
    pre.innerHTML = pre.innerHTML.split("\n").map((line, i) => `<fx-old class="r${i}">${line}</fx-old>`).join("\n")
      + part("unwanted d1", `  "id": 724712,`) + part("unwanted d2", `  "private": false,`) + part("unwanted d3", `  "owner": { … },`);
    add(c, ".story-art", part("count all", "100 fields") + part("count kept", "2 fields"));
  },
  chain(c) {
    c.querySelectorAll("li").forEach((li) => {
      li.classList.add("fx-host");
      li.insertAdjacentHTML("beforeend", part("dot"));
    });
    add(c, "li", part("val v1", "octocat"));
    c.querySelectorAll("li")[1].insertAdjacentHTML("beforeend", part("val v2", "8 repos"));
  },
  prompt(c) {
    swap(c, "mark", part("fill fill-a", "octocat") + part("fill fill-b", "hubot"));
    add(c, ".story-art", part("arg a1", "login: octocat") + part("arg a2", "login: hubot"));
  },
  edit(c) {
    const box = add(c, ".story-revision", part("flagged", "vague name") + part("score", "Quality") + part("meter", "<fx-t></fx-t>"));
    box.classList.add("fx-host");
    c.querySelector("del").classList.add("fx-host");
    c.querySelector("del").insertAdjacentHTML("beforeend", part("strike"));
  },
  approval(c) {
    c.querySelector(".story-decision").classList.add("fx-host");
    swap(c, "small", part("by", "Approved by ada"));
    swap(c, ".story-decision > span", part("sent", "✓ Request sent · 201 Created"));
    add(c, ".story-decision", part("btns", `<fx-t class="yes">Approve</fx-t><fx-t>Deny</fx-t>`) + hand);
  },
  log(c) {
    add(c, ".story-art", part("detail", `<fx-t>404 · issue not found</fx-t><fx-t>Support client · token [redacted]</fx-t>`));
  },
  pass(c) {
    c.querySelector(".story-pass-face").classList.add("fx-host");
    wrap(c.querySelector("code"), "scope");
    add(c, "code", part("tickbox", "<fx-t></fx-t>"));
    c.querySelector("code").classList.add("fx-host");
    add(c, ".story-pass-face", part("other", "1 of 6") + part("secret", "mcpf_7f3a…") + part("revoked", "Revoked"));
  },
  trace(c) {
    const lines = add(c, ".story-lines", part("find", "<fx-t>find</fx-t> <fx-t class=\"typed\">A7F3K2QX</fx-t>"));
    lines.classList.add("fx-host");
  },
  appsite(c) {
    const box = add(c, ".story-asks", part("doc", `<fx-t class="from">https://claude.ai/…</fx-t><fx-t>name: Claude</fx-t><fx-t>returns to: claude.ai</fx-t>`));
    box.classList.add("fx-host");
    for (const el of c.querySelectorAll("dd")) {
      wrap(el);
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part("tick", "✓"));
    }
  },
  vaults(c) {
    const row = add(c, ".story-vault-row", part("wall") + part("why", "Acme can’t read Globex’s rows"));
    row.classList.add("fx-host");
    [...row.children].slice(0, 2).forEach((box, i) => {
      box.classList.add("fx-host");
      box.insertAdjacentHTML("beforeend", part("req", ["query", "query"][i]));
    });
  },
  policy(c) {
    const [hosts, , db] = c.querySelectorAll("dd");
    for (const [el, html] of [[hosts, part("try yes", "✓ api.acme.com") + part("try no", "✕ pastebin.com")], [db, part("try no", "✕ Refused")]]) {
      wrap(el);
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", html);
    }
    add(c, ".story-art", part("rate", `<fx-t>calls / min</fx-t>${"<i></i>".repeat(10)}<fx-t class="over">429</fx-t>`));
  },
  timeline(c) {
    const steps = c.querySelectorAll("li");
    steps.forEach((li) => {
      li.classList.add("fx-host");
      li.insertAdjacentHTML("beforeend", part("track"));
    });
    steps[2].insertAdjacentHTML("beforeend", hand);
    swap(c, "li:nth-child(2) small", part("calls-ok", "✓ Calls look good"));
    add(c, ".story-art", part("fleet", ["Acme", "Globex", "Initech"].map((n) => `<fx-t class="unit">${n} <fx-t class="ver"><fx-t>v2</fx-t><fx-t>v3</fx-t></fx-t></fx-t>`).join("")));
  },
  consent(c) {
    const img = c.querySelector("img");
    const pan = document.createElement("fx-pan");
    img.before(pan);
    pan.append(img);
    pan.insertAdjacentHTML("beforeend", part("allow", hand));
    add(c, ".story-art", part("linked", `<fx-t class="ends"><fx-t>Claude</fx-t><fx-t class="wire"></fx-t><fx-t>Order desk</fx-t></fx-t><fx-t>✓ Connected</fx-t>`));
  },
  issuer(c) {
    add(c, ".story-art", part("token good", "<fx-t>token</fx-t><fx-t>✓</fx-t>") + part("token stranger", "<fx-t>token</fx-t><fx-t>unknown issuer ✕</fx-t>"));
  },
  identity(c) {
    const box = add(c, ".story-handoff", part("person", `<fx-t>dana</fx-t><fx-t class="seal">signed</fx-t>`) + part("caller", "caller = dana ✓"));
    box.classList.add("fx-host");
  },
  portal(c) {
    const html = [
      `<i></i><i></i><i class="plus"></i>`,
      `<fx-t class="key">mcpf_…</fx-t>`,
      `<fx-t class="toggle"></fx-t>`,
      `<fx-t class="client">Claude</fx-t>`,
    ];
    c.querySelectorAll(".story-launcher span").forEach((el, i) => {
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part(`task k${i}`, html[i]));
    });
  },
  dns(c) {
    c.querySelector(".story-dns-record").classList.add("fx-host");
    wrap(c.querySelector("strong"));
    swap(c, ".story-dns-record > span", part("look", "Looking up the TXT record") + part("sweep"));
    add(c, ".story-dns-record", part("value", "domain-verify=4c1e…"));
  },
  branding(c) {
    const page = ([name, colour, art], i) => `<fx-t class="page g${i}" style="--c:${colour}">
      <fx-t class="form"><fx-t class="id"><fx-t class="logo">${name[0]}</fx-t>${name}</fx-t><fx-t class="title">Sign in</fx-t><fx-t class="input"></fx-t><fx-t class="input"></fx-t><fx-t class="submit">Sign in</fx-t></fx-t>
      <svg viewBox="0 0 60 100" preserveAspectRatio="xMidYMax slice">${picture[art]}</svg></fx-t>`;
    add(c, ".story-art", part("stage", part("settings", `
      <fx-t class="field"><fx-t class="label">Product name</fx-t><fx-t class="name">${brands.map(([n], i) => `<fx-t class="n${i}">${n}</fx-t>`).join("")}</fx-t></fx-t>
      <fx-t class="field"><fx-t class="label">Main colour</fx-t><fx-t class="palette">${brands.map(([, col], i) => `<fx-t class="s${i}" style="--c:${col}"></fx-t>`).join("")}${hand}</fx-t></fx-t>`)
      + part("signin", brands.map(page).join(""))));
  },
  usage(c) {
    swap(c, "strong", part("odo", `<fx-t>1</fx-t><fx-t class="tens"><fx-t>2</fx-t><fx-t>3</fx-t></fx-t><fx-t class="ones"><fx-t>8</fx-t><fx-t>9</fx-t><fx-t>0</fx-t><fx-t>1</fx-t></fx-t>`));
    add(c, ".story-art", part("hours", `<i style="--h:.35"></i><i style="--h:.6"></i><i style="--h:.45"></i><i style="--h:.8"></i><i class="now"></i>`) + part("call call-1") + part("call call-2") + part("call call-3"));
  },
  nodes(c) {
    const box = c.querySelector(".story-topology");
    box.classList.add("fx-host");
    box.querySelectorAll("b").forEach((el, i) => {
      el.classList.add("fx-host");
      el.insertAdjacentHTML("beforeend", part("extra m1") + part("extra m2") + part("times", i ? "×2" : "×3")
        + part("load l1") + part("load l2") + part("load l3") + part("wire"));
    });
  },
  keys(c) {
    const outer = c.querySelector(".story-nested");
    for (const el of [outer, ...outer.querySelectorAll("div")]) {
      el.classList.add("fx-host");
      const old = document.createElement("fx-old");
      el.firstChild.replaceWith(old);
      old.append(["KMS key", "Tenant data key", "Sealed secret"][[outer, ...outer.querySelectorAll("div")].indexOf(el)]);
    }
    const [data, secret] = outer.querySelectorAll("div");
    data.insertAdjacentHTML("beforeend", part("turn", "rotated ↻"));
    secret.insertAdjacentHTML("beforeend", part("original", "sk_live_42ab") + part("shut") + part("again", "<fx-t>Resealed </fx-t>✓"));
  },
};

export function mountCardAnimations(root = document) {
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const touch = matchMedia("(hover: none)");
  const cards = [...root.querySelectorAll(".story-cards > article")];
  let active = null; // the one card that is playing or holding its last frame
  let onEnd = null;
  let run = 0; // tells a finished run apart from one that was stopped

  for (const card of cards) scenes[card.classList[0].replace("story-", "")]?.(card);

  // Stop wherever the sequence is and ease straight back to the resting card, without replaying it.
  const rest = (card) => {
    const from = new Map();
    for (const animation of card.getAnimations({ subtree: true })) {
      if (animation.id === "card-rest") continue;
      const { target } = animation.effect;
      if (!from.has(target)) from.set(target, {});
      const style = getComputedStyle(target);
      for (const frame of animation.effect.getKeyframes())
        for (const name of Object.keys(frame))
          if (!["offset", "computedOffset", "easing", "composite"].includes(name)) from.get(target)[name] = style[name];
    }
    card.classList.remove("is-playing");
    for (const [target, frame] of from) target.animate([{ ...frame, offset: 0 }], { id: "card-rest", duration: 220, easing: "ease-out" });
  };

  const stop = (card = active) => {
    if (!card || card !== active) return;
    run++;
    active = onEnd = null;
    rest(card);
  };

  const play = (card, done = null) => {
    if (still.matches) return done?.();
    if (active === card) {
      onEnd ??= done;
      return;
    }
    stop();
    for (const animation of card.getAnimations({ subtree: true })) if (animation.id === "card-rest") animation.cancel();
    active = card;
    onEnd = done;
    const mine = ++run;
    card.classList.add("is-playing");
    // allSettled: a stopped run rejects its promises, and `run` has already moved on.
    Promise.allSettled(card.getAnimations({ subtree: true }).map((a) => a.finished)).then(() => mine === run && onEnd?.());
  };

  const waiting = new Set(); // touch: cards in view that have not played yet
  const next = () => {
    if (active || !waiting.size) return;
    const [card] = waiting;
    waiting.delete(card);
    seen.unobserve(card.querySelector(".story-art"));
    // Every sequence ends on a held frame, so the result can be read before it clears.
    play(card, () => { stop(card); next(); });
  };
  const seen = new IntersectionObserver((entries) => {
    if (!touch.matches || still.matches) return;
    for (const { target, isIntersecting } of entries) waiting[isIntersecting ? "add" : "delete"](target.closest("article"));
    next();
  }, { threshold: 0.85 });

  for (const card of cards) {
    card.addEventListener("pointerenter", (e) => e.pointerType !== "touch" && play(card));
    card.addEventListener("pointerleave", (e) => e.pointerType !== "touch" && !card.contains(document.activeElement) && stop(card));
    card.addEventListener("focusin", () => play(card));
    card.addEventListener("focusout", (e) => !card.contains(e.relatedTarget) && !card.matches(":hover") && stop(card));
    seen.observe(card.querySelector(".story-art"));
  }
  still.addEventListener("change", () => stop());
  return { cards, play, stop };
}
