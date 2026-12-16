// The dotted field behind "From nothing to a working tool": faint dots on a
// 14px grid, a few lit in the brand colours and flipping every few seconds,
// a trail under the pointer and a ripple where you click. Pauses off screen;
// one still frame (nothing lit) under reduced motion.

const GAP = 14;
const TRAIL = 46;
const FADE = 90;

/** `round(n * rate)` distinct indices below `n`, chosen with `rand`. */
export function pickLit(n, rate, rand) {
  const want = Math.min(n, Math.round(n * rate));
  const out = new Set();
  while (out.size < want) out.add(Math.floor(rand() * n));
  return [...out];
}

/** Paint the field into `canvas` (sized to its parent); returns a cleanup function. */
export function mountSectionDots(canvas) {
  const host = canvas.parentElement;
  const ctx = canvas.getContext("2d");
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const css = (n) => getComputedStyle(host).getPropertyValue(n).trim();
  let dots = [];
  let w = 0;
  let h = 0;
  let raf = 0;
  let on = false;
  const trail = [];
  const ripples = [];

  const layout = () => {
    const r = devicePixelRatio || 1;
    w = host.clientWidth;
    h = host.clientHeight;
    canvas.width = w * r;
    canvas.height = h * r;
    ctx.setTransform(r, 0, 0, r, 0, 0);
    const now = performance.now();
    dots = [];
    for (let y = GAP / 2; y < h; y += GAP)
      for (let x = GAP / 2; x < w; x += GAP)
        dots.push({ x, y, lit: false, pink: Math.random() < 0.35, next: now + 2200 + Math.random() * 3800 });
    if (!reduce) for (const i of pickLit(dots.length, 0.03, Math.random)) dots[i].lit = true;
    draw(now);
  };

  const draw = (t) => {
    ctx.clearRect(0, 0, w, h);
    const dot = css("--dot") || "0,0,0";
    const a0 = Number(css("--dot-a") || 0.12);
    const hi1 = css("--dot-hi-1") || "67,56,202";
    const hi2 = css("--dot-hi-2") || "194,24,91";
    const box = canvas.getBoundingClientRect();
    const covers = [...host.querySelectorAll("[data-occlude]")].map((e) => {
      const r = e.getBoundingClientRect();
      return [r.left - box.left - 6, r.top - box.top - 6, r.right - box.left + 6, r.bottom - box.top + 6];
    });
    while (trail.length && t - trail[0].t > 600) trail.shift();
    while (ripples.length && t - ripples[0].t > 1200) ripples.shift();
    for (const d of dots) {
      if (covers.some((o) => d.x > o[0] && d.x < o[2] && d.y > o[1] && d.y < o[3])) continue;
      const fade = Math.min(1, d.x / FADE, (w - d.x) / FADE, d.y / FADE, (h - d.y) / FADE);
      if (fade <= 0) continue;
      let k = d.lit ? 1 : 0;
      for (const p of trail) {
        const s = Math.hypot(d.x - p.x, d.y - p.y);
        if (s < TRAIL) {
          const u = 1 - s / TRAIL;
          k = Math.max(k, u * u * (3 - 2 * u));
        }
      }
      for (const r of ripples) {
        const radius = ((t - r.t) / 1200) * 220;
        const s = Math.abs(Math.hypot(d.x - r.x, d.y - r.y) - radius);
        if (s < 10) k = Math.max(k, (1 - s / 10) * (1 - (t - r.t) / 1200));
      }
      ctx.globalAlpha = fade * (k ? Math.max(a0, k) : a0);
      ctx.fillStyle = `rgb(${k ? (d.pink ? hi2 : hi1) : dot})`;
      ctx.fillRect(d.x - 1, d.y - 1, 2, 2);
    }
    ctx.globalAlpha = 1;
  };

  const tick = (t) => {
    for (const d of dots)
      if (t >= d.next) {
        d.lit = Math.random() < 0.03;
        d.next = t + 2200 + Math.random() * 3800;
      }
    draw(t);
    raf = requestAnimationFrame(tick);
  };

  const sized = new ResizeObserver(layout);
  sized.observe(host);
  const seen = new IntersectionObserver(([e]) => {
    on = e.isIntersecting;
    if (on && !reduce && !raf) raf = requestAnimationFrame(tick);
    if (!on && raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
  });
  seen.observe(host);
  const point = (e) => {
    if (!on) return;
    const b = canvas.getBoundingClientRect();
    trail.push({ x: e.clientX - b.left, y: e.clientY - b.top, t: performance.now() });
    if (trail.length > 60) trail.shift();
  };
  const click = (e) => {
    const b = canvas.getBoundingClientRect();
    ripples.push({ x: e.clientX - b.left, y: e.clientY - b.top, t: performance.now() });
  };
  const themeWatch = new MutationObserver(() => draw(performance.now()));
  themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  if (!reduce) {
    addEventListener("pointermove", point, { passive: true });
    host.addEventListener("click", click);
  }
  return () => {
    sized.disconnect();
    seen.disconnect();
    themeWatch.disconnect();
    removeEventListener("pointermove", point);
    host.removeEventListener("click", click);
    if (raf) cancelAnimationFrame(raf);
  };
}
