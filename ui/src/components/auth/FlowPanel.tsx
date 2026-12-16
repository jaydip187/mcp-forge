import { useEffect, useRef } from "react";

import { routeFor } from "./flowRoute";

const HUB = { x: 310, y: 205 };
const AGENTS = [
  { label: "Claude", y: 95, color: "#d97757", tag: "C" },
  { label: "Cursor", y: 205, color: "#111111", tag: "▲" },
  { label: "VS Code", y: 315, color: "#2563eb", tag: "V" },
];
const SOURCES = [
  { label: "OpenAPI", y: 55, color: "#0ea5e9", tag: "API" },
  { label: "PostgreSQL", y: 160, color: "#9333ea", tag: "SQL" },
  { label: "MongoDB", y: 260, color: "#16a34a", tag: "DB" },
  { label: "GraphQL", y: 360, color: "#db2777", tag: "GQL" },
];
const agentWire = (y: number) => `M128 ${y} C 210 ${y}, 220 ${HUB.y}, ${HUB.x - 34} ${HUB.y}`;
const sourceWire = (y: number) => `M${HUB.x + 34} ${HUB.y} C 400 ${HUB.y}, 400 ${y}, 472 ${y}`;

function Node({ x, y, w, label, tag, color }: { x: number; y: number; w: number; label: string; tag: string; color: string }) {
  const tw = tag.length > 1 ? 30 : 20;
  return (
    <g>
      <rect x={x} y={y - 18} width={w} height={36} rx={8} className="fill-background stroke-input" />
      <rect x={x + 8} y={y - 10} width={tw} height={20} rx={5} fill={color} />
      <text x={x + 8 + tw / 2} y={y + 4} textAnchor="middle" className="fill-white font-mono text-[10px] font-semibold">
        {tag}
      </text>
      <text x={x + tw + 16} y={y + 4.5} className="fill-foreground text-[12.5px] font-medium">
        {label}
      </text>
    </g>
  );
}

/** One slow dot carries a call agent → mcp-forge → source and back, then rests. */
function useTravellingDot(svg: React.RefObject<SVGSVGElement | null>, dot: React.RefObject<SVGCircleElement | null>) {
  useEffect(() => {
    const root = svg.current;
    const d = dot.current;
    if (!root || !d || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const wires = (kind: string) => [...root.querySelectorAll<SVGPathElement>(`path[data-wire="${kind}"]`)];
    const left = wires("agent");
    const right = wires("source");
    let alive = true;
    let visible = true;
    const io = new IntersectionObserver(([e]) => (visible = !!e?.isIntersecting));
    io.observe(root);
    const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
    const travel = (p: SVGPathElement, ms: number, back = false) =>
      new Promise<void>((done) => {
        const len = p.getTotalLength();
        const t0 = performance.now();
        const frame = (t: number) => {
          if (!alive) return done();
          let u = Math.min(1, (t - t0) / ms);
          u = u < 0.5 ? 2 * u * u : 1 - (-2 * u + 2) ** 2 / 2;
          const q = p.getPointAtLength(len * (back ? 1 - u : u));
          d.setAttribute("cx", String(q.x));
          d.setAttribute("cy", String(q.y));
          if (u < 1) requestAnimationFrame(frame);
          else done();
        };
        requestAnimationFrame(frame);
      });
    void (async () => {
      for (let i = 0; alive; i++) {
        if (!visible) {
          await sleep(1000);
          continue;
        }
        const { agent, source } = routeFor(i);
        d.classList.remove("fill-success");
        d.setAttribute("opacity", "1");
        await travel(left[agent]!, 1200);
        await travel(right[source]!, 1100);
        await sleep(250);
        d.classList.add("fill-success");
        await travel(right[source]!, 1100, true);
        await travel(left[agent]!, 1200, true);
        d.setAttribute("opacity", "0");
        await sleep(1400);
      }
    })();
    return () => {
      alive = false;
      io.disconnect();
    };
  }, [svg, dot]);
}

/** The sign-in screen's right side: how a call flows through this server. */
export function FlowPanel({ version }: { version?: string }) {
  const svg = useRef<SVGSVGElement>(null);
  const dot = useRef<SVGCircleElement>(null);
  useTravellingDot(svg, dot);
  return (
    <aside className="dot-texture relative hidden flex-col overflow-hidden border-l bg-sidebar px-11 pt-10 pb-9 min-[900px]:flex" aria-hidden="true">
      <p className="font-mono text-[11px] font-medium tracking-wide text-faint uppercase">How calls flow through this server</p>
      <svg ref={svg} viewBox="0 0 620 390" className="mt-2 block h-auto w-full overflow-visible">
        <text x={20} y={20} className="fill-faint font-mono text-[10.5px] tracking-wider">
          AGENTS
        </text>
        <text x={600} y={20} textAnchor="end" className="fill-faint font-mono text-[10.5px] tracking-wider">
          YOUR SOURCES
        </text>
        {AGENTS.map((a) => (
          <path key={a.label} data-wire="agent" d={agentWire(a.y)} className="fill-none stroke-foreground/15" strokeWidth={1.3} strokeDasharray="3 4" />
        ))}
        {SOURCES.map((s) => (
          <path key={s.label} data-wire="source" d={sourceWire(s.y)} className="fill-none stroke-foreground/15" strokeWidth={1.3} strokeDasharray="3 4" />
        ))}
        {AGENTS.map((a) => (
          <Node key={a.label} x={20} y={a.y} w={108} label={a.label} tag={a.tag} color={a.color} />
        ))}
        {SOURCES.map((s) => (
          <Node key={s.label} x={472} y={s.y} w={128} label={s.label} tag={s.tag} color={s.color} />
        ))}
        <rect x={HUB.x - 30} y={HUB.y - 30} width={60} height={60} rx={14} className="fill-foreground" />
        <text x={HUB.x} y={HUB.y + 7} textAnchor="middle" className="fill-background text-[20px] font-extrabold">
          M
        </text>
        <text x={HUB.x} y={HUB.y + 52} textAnchor="middle" className="fill-faint font-mono text-[11px] font-medium">
          mcp-forge
        </text>
        <circle ref={dot} r={4} className="fill-foreground" opacity={0} />
      </svg>

      <div className="mt-auto flex items-center gap-3 rounded-[10px] border border-input bg-background px-3.5 py-3 text-[13px]">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <span className="rounded-[3px] bg-m-post/12 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-m-post">POST</span>
          <b className="font-semibold">create_refund</b>
          <small className="truncate text-xs text-faint">· Stripe billing</small>
          <span className="ml-auto inline-flex h-5 items-center gap-1.5 rounded-full bg-warning/12 px-2 text-[11.5px] font-medium whitespace-nowrap text-warning">
            <span className="size-1.5 rounded-full bg-current" /> Waiting · Claude
          </span>
        </div>
        <div className="flex gap-1.5">
          <span className="inline-flex h-[26px] items-center rounded-[5px] border border-input px-2.5 text-xs font-medium">Deny</span>
          <span className="inline-flex h-[26px] items-center rounded-[5px] bg-foreground px-2.5 text-xs font-medium text-background">Approve</span>
        </div>
      </div>
      <div className="mt-5 flex items-end justify-between gap-4">
        <p className="max-w-[26ch] font-serif text-[22px] leading-tight">Agents call your tools. You see and approve every call.</p>
        {version && <small className="font-mono text-xs text-faint">v{version}</small>}
      </div>
    </aside>
  );
}
