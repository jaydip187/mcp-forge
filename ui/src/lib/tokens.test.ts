import { readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, test } from "vitest";

/** `--name: value;` pairs of the first block opened by `selector {`. */
export function tokens(css: string, selector: string): Map<string, string> {
  const start = css.indexOf(`${selector} {`);
  if (start < 0) throw new Error(`no ${selector} block`);
  const body = css.slice(start, css.indexOf("}", start));
  return new Map([...body.matchAll(/--([\w-]+):\s*([^;]+);/g)].map((m) => [m[1]!, m[2]!.trim()]));
}

/** Every `gradient(` must have an `allowed gradient` note just before it. */
export function strayGradients(css: string): number[] {
  const out: number[] = [];
  for (const m of css.matchAll(/gradient\(/g)) {
    const before = css.slice(Math.max(0, m.index! - 160), m.index);
    if (!before.includes("allowed gradient")) out.push(m.index!);
  }
  return out;
}

const LIGHT: Record<string, string> = {
  background: "#ffffff",
  sidebar: "#fafaf9",
  muted: "#f7f7f6",
  accent: "#f3f3f1",
  foreground: "#0a0b0f",
  "muted-foreground": "#5f5f66",
  faint: "#8b8b92",
  border: "#ececec",
  input: "rgba(0,0,0,.1)",
  brand: "#4338ca",
  "brand-tint": "rgba(67,56,202,.07)",
  "brand-2": "#c2185b",
  primary: "#0a0b0f",
  "primary-foreground": "#ffffff",
  ring: "#4338ca",
};

const DARK: Record<string, string> = {
  background: "#08090a",
  sidebar: "#0c0d0f",
  muted: "#111215",
  accent: "#16171a",
  foreground: "#f5f5f4",
  "muted-foreground": "#a1a1aa",
  faint: "#71717a",
  border: "#1c1d20",
  input: "rgba(255,255,255,.1)",
  brand: "#a5b4fc",
  "brand-tint": "rgba(165,180,252,.1)",
  "brand-2": "#ff6fa5",
  primary: "#f5f5f4",
  "primary-foreground": "#08090a",
  ring: "#a5b4fc",
};

const appCss = readFileSync(path.resolve(__dirname, "../index.css"), "utf8");

describe("design tokens", () => {
  test("light tokens match the design", () => {
    const root = tokens(appCss, ":root");
    for (const [k, v] of Object.entries(LIGHT)) expect(root.get(k), k).toBe(v);
  });

  test("dark tokens match the design", () => {
    const dark = tokens(appCss, ".dark");
    for (const [k, v] of Object.entries(DARK)) expect(dark.get(k), k).toBe(v);
  });

  test("no decorative gradients", () => {
    expect(strayGradients(appCss)).toEqual([]);
  });
});

describe("the site shares the app's tokens", () => {
  const siteCss = readFileSync(path.resolve(__dirname, "../../../site/style.css"), "utf8");
  const SHARED = ["background", "foreground", "muted-foreground", "faint", "border", "brand", "brand-tint", "brand-2"];

  test("light values match", () => {
    const site = tokens(siteCss, ":root");
    for (const k of SHARED) expect(site.get(k), k).toBe(LIGHT[k]);
  });

  test("dark values match", () => {
    const site = tokens(siteCss, ':root[data-theme="dark"]');
    for (const k of SHARED) expect(site.get(k), k).toBe(DARK[k]);
  });

  test("no decorative gradients on the site", () => {
    expect(strayGradients(siteCss)).toEqual([]);
  });
});
