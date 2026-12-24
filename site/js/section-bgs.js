// Interactive backgrounds for the home page's sections, one per section, each
// tied to what mcp-forge does (sources wired in, fields picked, tenants...).
// Colours come from the site's --dot (ink) and --dot-hi-1 / --dot-hi-2 (indigo,
// pink) tokens, so they follow the theme. Paused off screen; one still frame
// under reduced motion and on touch screens (no pointer to follow).
// The dotted field behind "Get started" lives in section-dots.js.

const TAU = Math.PI * 2;
const rnd = (a, b) => a + Math.random() * (b - a);
const rgba = (c, a) => `rgba(${c},${Math.max(0, Math.min(1, a))})`;
/** 1 at the pointer, falling to 0 at distance `r`. */
const near = (s, x, y, r) => {
  if (!s.p.in) return 0;
  const d = Math.hypot(x - s.p.x, y - s.p.y);
  return d < r ? 1 - d / r : 0;
};

/** Up to three of `dots`, each more than `apart` from the others. */
export function pickThree(dots, apart, rand = Math.random) {
  const got = [];
  for (let k = 0; k < 200 && got.length < 3 && dots.length; k++) {
    const d = dots[Math.floor(rand() * dots.length)];
    if (got.every((g) => Math.hypot(g.x - d.x, g.y - d.y) > apart)) got.push(d);
  }
  return got;
}

const newCall = (x, y, rand) => {
  const a = rand() * TAU, v = 0.25 + rand() * 0.35;
  return { x, y, vx: Math.cos(a) * v, vy: Math.sin(a) * v };
};

/** Hosted background: walled rooms of different heights in columns that fill `w` by `h`, with a few calls in each. */
export function layRooms(w, h, rand = Math.random) {
  const gap = 18, cols = Math.max(1, Math.round(w / 200)), cw = (w - gap * (cols + 1)) / cols, rooms = [];
  for (let i = 0; i < cols; i++)
    for (let y = -rand() * 110; y < h; ) {
      const room = { x: gap + i * (cw + gap), y, w: cw, h: 90 + rand() * 110, lit: 0, beat: rand() * TAU };
      room.calls = Array.from({ length: 2 + Math.floor(rand() * 3) }, () => newCall(room.x + 10 + rand() * (room.w - 20), y + 10 + rand() * (room.h - 20), rand));
      rooms.push(room);
      y += room.h + gap;
    }
  return rooms;
}

/** Move one call a frame on, towards `to` if given; it turns back at its room's walls. */
export function stepCall(call, room, to) {
  if (to) { call.x += (to.x - call.x) * 0.012; call.y += (to.y - call.y) * 0.012; }
  call.x += call.vx;
  call.y += call.vy;
  const pad = 6;
  for (const [p, v, from, size] of [["x", "vx", room.x, room.w], ["y", "vy", room.y, room.h]]) {
    if (call[p] < from + pad) { call[p] = from + pad; call[v] = Math.abs(call[v]); }
    if (call[p] > from + size - pad) { call[p] = from + size - pad; call[v] = -Math.abs(call[v]); }
  }
}

const FX = {
  // Works with: sources as a constellation; lines reach out to the pointer.
  constellation: {
    setup(s) {
      s.n = Array.from({ length: Math.round((s.w * s.h) / 9000) }, () => ({ x: rnd(0, s.w), y: rnd(0, s.h), vx: rnd(-0.15, 0.15), vy: rnd(-0.15, 0.15) }));
    },
    draw(ctx, s, c) {
      for (const n of s.n) {
        n.x = (n.x + n.vx + s.w) % s.w;
        n.y = (n.y + n.vy + s.h) % s.h;
      }
      for (let i = 0; i < s.n.length; i++)
        for (let j = i + 1; j < s.n.length; j++) {
          const a = s.n[i], b = s.n[j], d = Math.hypot(a.x - b.x, a.y - b.y);
          if (d < 110) {
            ctx.strokeStyle = rgba(c.ink, 0.07 * (1 - d / 110));
            ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y); ctx.stroke();
          }
        }
      for (const n of s.n) {
        const k = near(s, n.x, n.y, 180);
        if (k) {
          ctx.strokeStyle = rgba(c.a, 0.5 * k);
          ctx.beginPath(); ctx.moveTo(n.x, n.y); ctx.lineTo(s.p.x, s.p.y); ctx.stroke();
        }
        ctx.fillStyle = k ? rgba(c.a, 0.4 + 0.6 * k) : rgba(c.ink, 0.18);
        ctx.beginPath(); ctx.arc(n.x, n.y, 1.6 + 1.4 * k, 0, TAU); ctx.fill();
      }
    },
  },

  // Web UI: a blueprint grid; a crosshair follows the pointer.
  blueprint: {
    setup() {},
    draw(ctx, s, c) {
      const g = 28;
      const line = (pos, len, vertical, ptr) => {
        const k = s.p.in ? Math.max(0, 1 - Math.abs(pos - ptr) / 140) : 0;
        ctx.strokeStyle = k ? rgba(c.a, 0.08 + 0.25 * k) : rgba(c.ink, (pos / g) % 5 === 0 ? 0.07 : 0.035);
        ctx.beginPath();
        if (vertical) { ctx.moveTo(pos + 0.5, 0); ctx.lineTo(pos + 0.5, len); } else { ctx.moveTo(0, pos + 0.5); ctx.lineTo(len, pos + 0.5); }
        ctx.stroke();
      };
      for (let x = 0; x <= s.w; x += g) line(x, s.h, true, s.p.x);
      for (let y = 0; y <= s.h; y += g) line(y, s.w, false, s.p.y);
      if (!s.p.in) return;
      ctx.setLineDash([4, 4]);
      ctx.strokeStyle = rgba(c.a, 0.45);
      ctx.beginPath(); ctx.moveTo(s.p.x, 0); ctx.lineTo(s.p.x, s.h); ctx.moveTo(0, s.p.y); ctx.lineTo(s.w, s.p.y); ctx.stroke();
      ctx.setLineDash([]);
      ctx.font = '500 10.5px "IBM Plex Mono", monospace';
      ctx.fillStyle = rgba(c.a, 0.8);
      ctx.fillText(`x ${Math.round(s.p.x)}  y ${Math.round(s.p.y)}`, s.p.x + 8, s.p.y - 8);
    },
  },

  // Built for: hexagons that glow under the pointer and fade behind it.
  hex: {
    setup(s) {
      const r = 18, hw = Math.sqrt(3) * r;
      s.r = r;
      s.cells = [];
      for (let row = 0, y = 0; y < s.h + r * 2; row++, y += r * 1.5)
        for (let x = ((row % 2) * hw) / 2; x < s.w + hw; x += hw) s.cells.push({ x, y, g: 0 });
    },
    draw(ctx, s, c) {
      for (const h of s.cells) {
        h.g = Math.max(near(s, h.x, h.y, 90), h.g * 0.95);
        ctx.beginPath();
        for (let i = 0; i < 6; i++) {
          const a = (TAU / 6) * i + Math.PI / 6;
          ctx[i ? "lineTo" : "moveTo"](h.x + (s.r - 1.5) * Math.cos(a), h.y + (s.r - 1.5) * Math.sin(a));
        }
        ctx.closePath();
        if (h.g > 0.01) { ctx.fillStyle = rgba(c.a, 0.14 * h.g); ctx.fill(); }
        ctx.strokeStyle = h.g > 0.01 ? rgba(c.a, 0.1 + 0.35 * h.g) : rgba(c.ink, 0.05);
        ctx.stroke();
      }
    },
  },

  // Curate: a field of dots, like the fields of an API answer. Every few seconds three
  // light up and join; the three nearest the pointer reach out to it.
  trio: {
    setup(s) {
      const top = s.host.querySelector("canvas").getBoundingClientRect();
      const boxes = (sel) => [...s.host.querySelectorAll(sel)].map((el) => el.getBoundingClientRect()).filter((r) => r.width).map((r) => ({ x: r.left - top.left, y: r.top - top.top, w: r.width, h: r.height }));
      const text = boxes(".curate > div > *, .forge-switch, .forge-caption"), taken = [...text, ...boxes(".pane, .trimmer")];
      s.dots = [];
      for (let gy = 14; gy < s.h; gy += 24)
        for (let gx = 14; gx < s.w; gx += 24) {
          const x = gx + rnd(-7, 7), y = gy + rnd(-7, 7);
          if (!taken.some((r) => x > r.x - 10 && x < r.x + r.w + 10 && y > r.y - 10 && y < r.y + r.h + 10)) s.dots.push({ x, y, g: 0 });
        }
      // Lines fade out behind text. The blur is slow to draw, so it is drawn once here.
      s.hush = document.createElement("canvas");
      s.hush.width = s.w;
      s.hush.height = s.h;
      const m = s.hush.getContext("2d");
      m.shadowColor = "#000";
      m.shadowBlur = 24;
      for (const r of text) m.fillRect(r.x - 6, r.y - 4, r.w + 12, r.h + 8);
      s.turn = null;
    },
    draw(ctx, s, c) {
      const turn = Math.floor(s.t / 5), u = s.t / 5 - turn, ease = (v) => { v = Math.max(0, Math.min(1, v)); return v * v * (3 - 2 * v); };
      if (turn !== s.turn) {
        s.turn = turn;
        s.trios = [];
        // One trio for each 650px of the section, so there is always one on screen.
        for (let y = 0; y < s.h; y += 650) s.trios.push(pickThree(s.dots.filter((d) => d.y >= y && d.y < y + 650), 120));
        s.lit = new Set(s.trios.flat());
      }
      for (const trio of s.trios)
        if (trio.length === 3)
          for (const [i, a] of trio.entries()) {
            const b = trio[(i + 1) % 3], k = ease((u - 0.15 - i * 0.13) / 0.13);
            if (!k) continue;
            ctx.strokeStyle = rgba(c.a, 0.6 * (1 - ease((u - 0.88) / 0.12)));
            ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k); ctx.stroke();
          }
      ctx.globalCompositeOperation = "destination-out";
      if (s.hush.width && s.hush.height) ctx.drawImage(s.hush, 0, 0, s.w, s.h);
      ctx.globalCompositeOperation = "source-over";
      const mine = [];
      if (s.p.in)
        for (const d of s.dots) {
          const far = Math.hypot(d.x - s.p.x, d.y - s.p.y);
          if (far > 90) continue;
          mine.push({ d, far });
          mine.sort((a, b) => a.far - b.far);
          mine.length = Math.min(3, mine.length);
        }
      for (const { d } of mine) { ctx.strokeStyle = rgba(c.b, 0.6); ctx.beginPath(); ctx.moveTo(d.x, d.y); ctx.lineTo(s.p.x, s.p.y); ctx.stroke(); }
      for (const d of s.dots) {
        const on = (u > 0.05 && u < 0.9 && s.lit.has(d)) || mine.some((q) => q.d === d);
        d.g += ((on ? 1 : 0) - d.g) * 0.12;
        ctx.fillStyle = d.g > 0.02 ? rgba(c.a, 0.35 + 0.65 * d.g) : rgba(c.ink, 0.6);
        ctx.beginPath(); ctx.arc(d.x, d.y, 1.5 + 3 * d.g, 0, TAU); ctx.fill();
      }
    },
  },

  // Tour: circuit traces carry pulses; near the pointer they light up and run faster.
  circuit: {
    setup(s) {
      const g = 24;
      s.traces = [];
      for (let i = 0; i < Math.round((s.w * s.h) / 14000); i++) {
        let x = Math.round(rnd(0, s.w) / g) * g, y = Math.round(rnd(0, s.h) / g) * g;
        const pts = [[x, y]];
        let dir = Math.random() < 0.5 ? 0 : 1;
        for (let k = 0; k < 4; k++) {
          const len = Math.round(rnd(2, 7)) * g * (Math.random() < 0.5 ? -1 : 1);
          if (dir) y += len; else x += len;
          dir ^= 1;
          pts.push([x, y]);
        }
        const segs = [];
        let L = 0;
        for (let k = 1; k < pts.length; k++) {
          const d = Math.hypot(pts[k][0] - pts[k - 1][0], pts[k][1] - pts[k - 1][1]);
          segs.push(d);
          L += d;
        }
        s.traces.push({ pts, segs, L, off: rnd(0, 1), spd: rnd(0.08, 0.18) });
      }
    },
    draw(ctx, s, c) {
      const at = (tr, f) => {
        let d = f * tr.L;
        for (let k = 0; k < tr.segs.length; k++) {
          if (d <= tr.segs[k]) {
            const a = tr.pts[k], b = tr.pts[k + 1], u = d / tr.segs[k];
            return [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u];
          }
          d -= tr.segs[k];
        }
        return tr.pts[tr.pts.length - 1];
      };
      for (const tr of s.traces) {
        const hot = tr.pts.reduce((m, [x, y]) => Math.max(m, near(s, x, y, 160)), 0);
        ctx.strokeStyle = hot ? rgba(c.a, 0.12 + 0.35 * hot) : rgba(c.ink, 0.07);
        ctx.beginPath();
        tr.pts.forEach(([x, y], i) => ctx[i ? "lineTo" : "moveTo"](x, y));
        ctx.stroke();
        const [ex, ey] = tr.pts[tr.pts.length - 1];
        ctx.fillStyle = rgba(c.ink, 0.14);
        ctx.fillRect(ex - 2, ey - 2, 4, 4);
        tr.f = ((tr.f ?? tr.off) + (tr.spd * (1 + 2.5 * hot)) / 60) % 1;
        const [px, py] = at(tr, tr.f);
        ctx.fillStyle = rgba(hot ? c.b : c.a, 0.35 + 0.55 * hot);
        ctx.beginPath(); ctx.arc(px, py, 2 + hot, 0, TAU); ctx.fill();
      }
    },
  },

  // Features: a grid of + marks that turn and grow near the pointer.
  plus: {
    setup() {},
    draw(ctx, s, c) {
      const g = 32;
      for (let y = g / 2; y < s.h; y += g)
        for (let x = g / 2; x < s.w; x += g) {
          const k = near(s, x, y, 170), r = 3 + 5 * k;
          ctx.save();
          ctx.translate(x, y);
          ctx.rotate((k * Math.PI) / 4);
          ctx.strokeStyle = k ? rgba(c.a, 0.2 + 0.6 * k) : rgba(c.ink, 0.12);
          ctx.lineWidth = 1 + k;
          ctx.beginPath(); ctx.moveTo(-r, 0); ctx.lineTo(r, 0); ctx.moveTo(0, -r); ctx.lineTo(0, r); ctx.stroke();
          ctx.restore();
        }
    },
  },

  // Numbers: faint falling digits, brighter near the pointer.
  rain: {
    setup(s) {
      s.cols = Array.from({ length: Math.ceil(s.w / 18) }, (_, i) => ({ x: i * 18 + 6, y: rnd(-s.h, s.h), v: rnd(0.4, 1.1) }));
    },
    draw(ctx, s, c) {
      ctx.font = '500 12px "IBM Plex Mono", monospace';
      for (const col of s.cols) {
        col.y += col.v;
        if (col.y > s.h + 200) col.y = rnd(-200, 0);
        for (let i = 0; i < 10; i++) {
          const y = col.y - i * 16;
          if (y < -10 || y > s.h + 10) continue;
          const k = near(s, col.x, y, 150);
          ctx.fillStyle = k ? rgba(c.a, (0.25 + 0.7 * k) * (1 - i / 10)) : rgba(c.ink, 0.1 * (1 - i / 10));
          ctx.fillText(String(Math.floor(s.t * 3 + col.x + i * 7) % 10), col.x, y);
        }
      }
    },
  },

  // Databases: table cells; the row and column under the pointer, cells flashing like queries.
  table: {
    setup(s) { s.cw = 72; s.ch = 28; s.flash = []; },
    draw(ctx, s, c) {
      const cols = Math.ceil(s.w / s.cw), rows = Math.ceil(s.h / s.ch);
      const pc = s.p.in ? Math.floor(s.p.x / s.cw) : -1, pr = s.p.in ? Math.floor(s.p.y / s.ch) : -1;
      if (Math.random() < 0.06) s.flash.push({ c: Math.floor(rnd(0, cols)), r: Math.floor(rnd(0, rows)), t: 1 });
      ctx.fillStyle = rgba(c.a, 0.06);
      if (pr >= 0) { ctx.fillRect(0, pr * s.ch, s.w, s.ch); ctx.fillRect(pc * s.cw, 0, s.cw, s.h); }
      if (pr >= 0) { ctx.fillStyle = rgba(c.a, 0.16); ctx.fillRect(pc * s.cw, pr * s.ch, s.cw, s.ch); }
      s.flash = s.flash.filter((f) => {
        f.t -= 0.02;
        ctx.fillStyle = rgba(c.b, 0.12 * f.t);
        ctx.fillRect(f.c * s.cw, f.r * s.ch, s.cw, s.ch);
        return f.t > 0;
      });
      ctx.strokeStyle = rgba(c.ink, 0.06);
      ctx.beginPath();
      for (let x = 0; x <= s.w; x += s.cw) { ctx.moveTo(x + 0.5, 0); ctx.lineTo(x + 0.5, s.h); }
      for (let y = 0; y <= s.h; y += s.ch) { ctx.moveTo(0, y + 0.5); ctx.lineTo(s.w, y + 0.5); }
      ctx.stroke();
      if (pr >= 0) { ctx.strokeStyle = rgba(c.a, 0.5); ctx.strokeRect(pc * s.cw + 0.5, pr * s.ch + 0.5, s.cw, s.ch); }
    },
  },

  // Hosted: every tenant is a room, and its calls stay inside it. The room under
  // the pointer lights up and its calls gather there; a click sends that room a call.
  rooms: {
    setup(s) {
      s.rooms = layRooms(s.w, s.h);
      // No rooms behind text: walls read as underlines there, and dots as full stops.
      const top = s.host.querySelector("canvas").getBoundingClientRect();
      for (const el of s.host.querySelectorAll(":scope > :is(p, h2), .shot-strip span")) {
        const r = el.getBoundingClientRect(), x = r.left - top.left, y = r.top - top.top;
        s.rooms = s.rooms.filter((m) => m.x > x + r.width || m.x + m.w < x || m.y > y + r.height || m.y + m.h < y);
      }
    },
    draw(ctx, s, c) {
      for (const m of s.rooms) {
        const inside = (q) => q.x >= m.x && q.x <= m.x + m.w && q.y >= m.y && q.y <= m.y + m.h;
        const here = s.p.in && inside(s.p);
        m.lit += ((here ? 1 : 0) - m.lit) * 0.1;
        for (const q of s.clicks) if (inside(q)) {
          m.calls.push(newCall(q.x, q.y, Math.random));
          if (m.calls.length > 9) m.calls.shift();
          m.lit = 1.6;
        }
        const lit = Math.min(1, m.lit), beat = Math.max(0, Math.sin(s.t * 0.5 + m.beat)) ** 12;
        ctx.beginPath(); ctx.roundRect(m.x + 0.5, m.y + 0.5, m.w, m.h, 10);
        ctx.fillStyle = lit > 0.01 ? rgba(c.a, 0.07 * lit) : rgba(c.a, 0.02);
        ctx.fill();
        ctx.strokeStyle = lit > 0.01 ? rgba(c.a, 0.22 + 0.5 * lit) : rgba(c.a, 0.2 + 0.2 * beat);
        ctx.stroke();
        // Calls close to each other in one room join up: they share its projects and secrets.
        for (const [i, a] of m.calls.entries()) {
          stepCall(a, m, here ? s.p : null);
          for (const b of m.calls.slice(i + 1)) {
            const d = Math.hypot(a.x - b.x, a.y - b.y);
            if (d > 80) continue;
            ctx.strokeStyle = rgba(c.a, (0.25 + 0.3 * lit) * (1 - d / 80));
            ctx.beginPath(); ctx.moveTo(a.x, a.y); ctx.lineTo(b.x, b.y); ctx.stroke();
          }
          ctx.fillStyle = rgba(c.a, 0.6 + 0.4 * lit);
          ctx.beginPath(); ctx.arc(a.x, a.y, 2 + lit, 0, TAU); ctx.fill();
        }
      }
    },
  },

  // Security: a force field round the pointer pushes the dots away.
  field: {
    setup(s) {
      s.d = [];
      for (let y = 9; y < s.h; y += 18) for (let x = 9; x < s.w; x += 18) s.d.push({ hx: x, hy: y, x, y });
    },
    draw(ctx, s, c) {
      if (s.p.in) { ctx.strokeStyle = rgba(c.a, 0.25); ctx.beginPath(); ctx.arc(s.p.x, s.p.y, 70, 0, TAU); ctx.stroke(); }
      for (const d of s.d) {
        let tx = d.hx, ty = d.hy;
        if (s.p.in) {
          const dx = d.hx - s.p.x, dy = d.hy - s.p.y, dist = Math.hypot(dx, dy);
          if (dist < 110) {
            const push = (110 - dist) * 0.55;
            tx += (dx / (dist || 1)) * push;
            ty += (dy / (dist || 1)) * push;
          }
        }
        d.x += (tx - d.x) * 0.15;
        d.y += (ty - d.y) * 0.15;
        const moved = Math.min(1, Math.hypot(d.x - d.hx, d.y - d.hy) / 30);
        ctx.fillStyle = moved > 0.05 ? rgba(c.a, 0.25 + 0.6 * moved) : rgba(c.ink, 0.14);
        ctx.beginPath(); ctx.arc(d.x, d.y, 1.3 + moved, 0, TAU); ctx.fill();
      }
    },
  },

  // Compare: two-tone dots; the dividing line follows the pointer.
  split: {
    setup(s) { s.sx = s.w / 2; },
    draw(ctx, s, c) {
      s.sx += ((s.p.in ? s.p.x : s.w / 2) - s.sx) * 0.1;
      for (let y = 10; y < s.h; y += 20)
        for (let x = 10; x < s.w; x += 20) {
          const k = Math.max(0, 1 - Math.abs(x - s.sx) / 60);
          ctx.fillStyle = rgba(x < s.sx ? c.a : c.b, 0.16 + 0.5 * k);
          ctx.beginPath(); ctx.arc(x, y, 1.4 + 1.6 * k, 0, TAU); ctx.fill();
        }
      ctx.strokeStyle = rgba(c.ink, 0.12);
      ctx.beginPath(); ctx.moveTo(s.sx, 0); ctx.lineTo(s.sx, s.h); ctx.stroke();
    },
  },

  // Agency: contour lines that bend away from the pointer.
  contour: {
    setup(s) { s.bend = 0; },
    draw(ctx, s, c) {
      s.bend += ((s.p.in ? 1 : 0) - s.bend) * 0.08;
      const n = 16, gap = s.h / n;
      for (let i = 0; i <= n; i++) {
        const base = i * gap;
        let maxk = 0;
        ctx.beginPath();
        for (let x = 0; x <= s.w; x += 8) {
          let y = base + Math.sin(x / 140 + i * 0.6 + s.t * 0.3) * 6;
          if (s.bend > 0.01) {
            const dx = x - s.p.x, dy = y - s.p.y;
            const g = Math.exp(-(dx * dx) / 9000) * Math.max(0, 1 - Math.abs(dy) / 120);
            y += Math.sign(dy || 1) * 40 * g * s.bend;
            maxk = Math.max(maxk, g * s.bend);
          }
          ctx[x ? "lineTo" : "moveTo"](x, y);
        }
        ctx.strokeStyle = maxk > 0.05 ? rgba(c.a, 0.1 + 0.4 * maxk) : rgba(c.ink, 0.07);
        ctx.stroke();
      }
    },
  },

  // What's new: twinkling sparkles that grow near the pointer; a click makes a burst.
  sparkle: {
    setup(s) {
      s.st = Array.from({ length: Math.round((s.w * s.h) / 6000) }, () => ({ x: rnd(0, s.w), y: rnd(0, s.h), ph: rnd(0, TAU), sp: rnd(0.6, 1.6) }));
      s.bits = [];
    },
    draw(ctx, s, c) {
      const star = (x, y, r) => {
        ctx.beginPath();
        ctx.moveTo(x, y - r); ctx.lineTo(x + r * 0.25, y - r * 0.25); ctx.lineTo(x + r, y); ctx.lineTo(x + r * 0.25, y + r * 0.25);
        ctx.lineTo(x, y + r); ctx.lineTo(x - r * 0.25, y + r * 0.25); ctx.lineTo(x - r, y); ctx.lineTo(x - r * 0.25, y - r * 0.25);
        ctx.closePath();
        ctx.fill();
      };
      for (const k of s.clicks)
        for (let i = 0; i < 18; i++) {
          const a = rnd(0, TAU), v = rnd(1.5, 4);
          s.bits.push({ x: k.x, y: k.y, vx: Math.cos(a) * v, vy: Math.sin(a) * v, t: 1, col: Math.random() < 0.5 ? c.a : c.b });
        }
      for (const st of s.st) {
        const tw = (Math.sin(s.t * st.sp + st.ph) + 1) / 2, k = near(s, st.x, st.y, 140);
        ctx.fillStyle = k ? rgba(c.a, 0.3 + 0.6 * k) : rgba(c.ink, 0.05 + 0.15 * tw);
        star(st.x, st.y, 1.5 + 2.5 * tw * (0.4 + k));
      }
      s.bits = s.bits.filter((b) => {
        b.x += b.vx; b.y += b.vy; b.vx *= 0.95; b.vy *= 0.95; b.t -= 0.02;
        ctx.fillStyle = rgba(b.col, b.t);
        star(b.x, b.y, 3 * b.t + 1);
        return b.t > 0;
      });
    },
  },

  // FAQ: gentle wave lines that swell near the pointer.
  waves: {
    setup() {},
    draw(ctx, s, c) {
      const n = 9, gap = s.h / (n + 1);
      for (let i = 1; i <= n; i++) {
        const base = i * gap;
        let hot = 0;
        ctx.beginPath();
        for (let x = 0; x <= s.w; x += 6) {
          const k = s.p.in ? Math.exp(-((x - s.p.x) ** 2) / 20000) * Math.max(0, 1 - Math.abs(base - s.p.y) / 220) : 0;
          hot = Math.max(hot, k);
          ctx[x ? "lineTo" : "moveTo"](x, base + Math.sin(x / 60 - s.t * 2 + i) * (3 + 22 * k));
        }
        ctx.strokeStyle = hot > 0.05 ? rgba(i % 2 ? c.a : c.b, 0.1 + 0.4 * hot) : rgba(c.ink, 0.06);
        ctx.stroke();
      }
    },
  },
};

/** The backgrounds a section can ask for with `data-bg`. */
export const KINDS = Object.keys(FX);

/** Run background `kind` in `canvas` (it covers its section); returns a cleanup function. */
export function mountSectionBg(canvas, kind) {
  const fx = FX[kind];
  if (!fx) return () => {};
  const host = canvas.parentElement;
  const ctx = canvas.getContext("2d");
  const still = matchMedia("(prefers-reduced-motion: reduce), (pointer: coarse)").matches;
  const s = { host, w: 0, h: 0, p: { x: 0, y: 0, in: false }, clicks: [], t: 0 };
  let raf = 0;
  let on = false;
  let colours = null;

  const readColours = () => {
    const css = getComputedStyle(host);
    const v = (n, d) => css.getPropertyValue(n).trim() || d;
    colours = { ink: v("--dot", "0,0,0"), a: v("--dot-hi-1", "67,56,202"), b: v("--dot-hi-2", "194,24,91") };
  };
  const frame = (ms) => {
    s.t = ms / 1000;
    ctx.clearRect(0, 0, s.w, s.h);
    fx.draw(ctx, s, colours);
    s.clicks = [];
  };
  const tick = (ms) => {
    frame(ms);
    raf = requestAnimationFrame(tick);
  };
  const layout = () => {
    const r = devicePixelRatio || 1;
    s.w = canvas.clientWidth;
    s.h = canvas.clientHeight;
    canvas.width = s.w * r;
    canvas.height = s.h * r;
    ctx.setTransform(r, 0, 0, r, 0, 0);
    fx.setup(s);
    frame(performance.now());
  };
  const local = (e) => {
    const b = canvas.getBoundingClientRect();
    return { x: e.clientX - b.left, y: e.clientY - b.top };
  };
  const move = (e) => { s.p = { ...local(e), in: true }; };
  const leave = () => { s.p.in = false; };
  const click = (e) => { s.clicks.push(local(e)); };

  readColours();
  const sized = new ResizeObserver(layout);
  sized.observe(canvas);
  const seen = new IntersectionObserver(([e]) => {
    on = e.isIntersecting;
    if (on && !still && !raf) raf = requestAnimationFrame(tick);
    if (!on && raf) { cancelAnimationFrame(raf); raf = 0; }
  });
  seen.observe(host);
  const themeWatch = new MutationObserver(() => { readColours(); if (!raf) frame(performance.now()); });
  themeWatch.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  if (!still) {
    host.addEventListener("pointermove", move, { passive: true });
    host.addEventListener("pointerleave", leave);
    host.addEventListener("pointerdown", click);
  }
  return () => {
    sized.disconnect();
    seen.disconnect();
    themeWatch.disconnect();
    host.removeEventListener("pointermove", move);
    host.removeEventListener("pointerleave", leave);
    host.removeEventListener("pointerdown", click);
    if (raf) cancelAnimationFrame(raf);
  };
}
