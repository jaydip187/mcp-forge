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

const appCss = readFileSync(path.resolve(__dirname, "../index.css"), "utf8");
const siteCss = readFileSync(path.resolve(__dirname, "../../../site/style.css"), "utf8");

describe("design tokens", () => {
  test.each([
    [":root", ':root[data-theme="light"]'],
    [".dark", ":root"],
  ])("%s matches the public site palette", (selector, siteSelector) => {
    const app = tokens(appCss, selector);
    const site = tokens(siteCss, siteSelector);
    for (const name of ["background", "foreground", "sidebar", "muted-foreground", "brand", "brand-2", "brand-tint", "border", "input", "faint", "primary-foreground"]) {
      expect(app.get(name), name).toBe(site.get(name));
    }
    expect(app.get("primary")).toBe(site.get("brand"));
    expect(app.get("ring")).toBe(site.get("brand"));
    expect(app.get("muted")).toBe(site.get("muted-bg"));
    expect(app.get("accent")).toBe(site.get("accent-bg"));
  });

  test("no decorative gradients", () => {
    expect(strayGradients(appCss)).toEqual([]);
  });
});

describe("public site themes", () => {
  test.each([
    [":root", "#171815", "#ff9967"],
    [':root[data-theme="light"]', "#fcfaf6", "#994520"],
  ])("%s uses the public copper palette", (selector, surface, accent) => {
    const theme = tokens(siteCss, selector);
    expect(theme.get("background")).toBe(surface);
    expect(theme.get("brand")).toBe(accent);
  });

  test("no decorative gradients on the site", () => {
    expect(strayGradients(siteCss)).toEqual([]);
  });
});
