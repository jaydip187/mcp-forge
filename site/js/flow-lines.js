// Flow lines behind the hero and the closing call to action: a bundle of thin
// curves, each a solid colour stepping from --flow-0 to --flow-1, breathing
// in opacity, with two short comets in the card tones running along them.
// Pauses off screen; one still frame under reduced motion.

const NS = "http://www.w3.org/2000/svg";
const H = 700;
const COMETS = ["#0ea5e9", "#9333ea", "#ea580c", "#db2777"];

/** The hero's wire `k` (0 = first, 1 = last) across a `W`-wide view box. */
export function flowPath(k, W) {
  return `M-80 ${655 + k * 70} C 300 ${690 + k * 30}, 600 ${600 - k * 30}, 860 ${380 - k * 40} S 1200 ${40 + k * 60}, ${W + 80} ${-40 + k * 110}`;
}

/** The closing section's wires: flatter, crossing the middle. */
export function ctaPath(k, W) {
  const y = 250 + k * 200;
  return `M-60 ${y + 120} C 380 ${y + 160}, 980 ${y - 160}, ${W + 60} ${y - 120}`;
}

const hex = (h) => {
  const n = parseInt(h.trim().slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
};
const mix = (a, b, t) => `rgb(${a.map((v, i) => Math.round(v + (b[i] - v) * t)).join(",")})`;
const ease = (x) => (x < 0.5 ? 2 * x * x : 1 - (-2 * x + 2) ** 2 / 2);

/** Draw the wires into `el` and animate them; returns a cleanup function. */
export function mountFlowLines(el, opts = {}) {
  const wires = opts.wires ?? 11;
  const W = 1400;
  const path = opts.kind === "cta" ? ctaPath : flowPath;
  el.setAttribute("viewBox", `0 0 ${W} ${H}`);
  el.setAttribute("preserveAspectRatio", "xMidYMid slice");
  el.setAttribute("aria-hidden", "true");
  const make = (width) => {
    const p = document.createElementNS(NS, "path");
    p.setAttribute("fill", "none");
    p.setAttribute("stroke-width", width);
    p.setAttribute("vector-effect", "non-scaling-stroke");
    el.appendChild(p);
    return p;
  };
  const lines = Array.from({ length: wires }, (_, i) => {
    const p = make("1.15");
    p.setAttribute("d", path(wires > 1 ? i / (wires - 1) : 0, W));
    return p;
  });
  const paint = () => {
    const s = getComputedStyle(el);
    const a = hex(s.getPropertyValue("--flow-0") || "#4338ca");
    const b = hex(s.getPropertyValue("--flow-1") || "#c2185b");
    lines.forEach((p, i) => p.setAttribute("stroke", mix(a, b, wires > 1 ? i / (wires - 1) : 0)));
  };
  paint();
  const themeWatch = new MutationObserver(paint);
  themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });

  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    lines.forEach((p) => (p.style.opacity = "0.8"));
    return () => themeWatch.disconnect();
  }

  const samples = lines.map((p) => {
    const L = p.getTotalLength();
    return Array.from({ length: 80 }, (_, j) => p.getPointAtLength((L * j) / 79));
  });
  const comets = [0, 1].map(() => {
    const p = make("2.2");
    p.setAttribute("stroke-linecap", "round");
    p.style.opacity = "0";
    return { el: p, wire: 0, begin: 0, dur: 0 };
  });
  const launch = (c, t) => {
    c.wire = Math.floor(Math.random() * wires);
    c.dur = 1100 + Math.random() * 1100;
    c.begin = t + 600 + Math.random() * 2200;
    c.el.setAttribute("stroke", COMETS[Math.floor(Math.random() * COMETS.length)]);
  };
  let raf = 0;
  let t0 = 0;
  const frame = (t) => {
    if (!t0) {
      t0 = t;
      comets.forEach((c, i) => {
        launch(c, t);
        c.begin = t + i * 900;
      });
    }
    lines.forEach((p, i) => {
      const wave = (Math.sin(((t - t0) / 5200 + i * 0.085) * 2 * Math.PI - Math.PI / 2) + 1) / 2;
      p.style.opacity = String(0.8 + 0.2 * wave);
    });
    for (const c of comets) {
      const u = (t - c.begin) / c.dur;
      if (u >= 1) launch(c, t);
      if (u < 0 || u >= 1) {
        c.el.style.opacity = "0";
        continue;
      }
      const pts = samples[c.wire];
      const pos = ease(u) * (pts.length - 1);
      const i = Math.floor(pos);
      const next = pts[Math.min(pts.length - 1, i + 1)];
      const f = pos - i;
      const tip = { x: pts[i].x + (next.x - pts[i].x) * f, y: pts[i].y + (next.y - pts[i].y) * f };
      const seg = [...pts.slice(Math.max(0, i - 4), i + 1), tip];
      c.el.setAttribute("d", seg.map((q, k) => `${k ? "L" : "M"}${q.x.toFixed(1)} ${q.y.toFixed(1)}`).join(""));
      c.el.style.opacity = String(Math.min(1, u / 0.18) * Math.min(1, (1 - u) / 0.22));
    }
    raf = requestAnimationFrame(frame);
  };
  const seen = new IntersectionObserver(
    ([e]) => {
      if (e.isIntersecting) {
        if (!raf) raf = requestAnimationFrame(frame);
      } else if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
    },
    { rootMargin: "15% 0px" },
  );
  seen.observe(el);
  return () => {
    seen.disconnect();
    themeWatch.disconnect();
    if (raf) cancelAnimationFrame(raf);
  };
}
