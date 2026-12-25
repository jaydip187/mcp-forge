import { readFileSync } from "node:fs";

import { afterEach, describe, expect, it, vi } from "vitest";

import type { BrandLook } from "./brand";
import { palette, type Palette } from "./brandPalette";

// Read, not imported: the Docker image builds the UI without the crates folder.
const colors = JSON.parse(readFileSync(new URL("../../../crates/core/tests/brand_colors.json", import.meta.url), "utf8")) as (Palette & { color: string; dark: boolean })[];

const look: BrandLook = {
  name: "Harborline",
  tenant: null,
  branded: true,
  logo: "/brand/logo?v=1",
  icon: "/brand/icon?v=1",
  picture: null,
  primary: "#17635a",
  theme: "dark",
  powered_by: null,
};

/** A page whose brand tag holds `content` (none when null). */
async function page(content: string | null, saved?: string, systemDark = false) {
  vi.resetModules();
  const dark = { on: false };
  const store = new Map(saved ? [["mcp-forge.theme", saved]] : []);
  const nodes: Record<string, { textContent: string; href?: string; id?: string }> = {};
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => store.set(k, v),
    removeItem: (k: string) => store.delete(k),
  });
  vi.stubGlobal("window", { matchMedia: () => ({ matches: systemDark, addEventListener: () => {} }) });
  vi.stubGlobal("document", {
    title: "mcp-forge",
    querySelector: (q: string) => (q.includes("forge-brand") ? (content === null ? null : { content }) : (nodes.icon ??= { textContent: "" })),
    getElementById: (id: string) => nodes[id] ?? null,
    createElement: () => ({ textContent: "" }),
    head: { append: (n: { id: string; textContent: string }) => (nodes[n.id] = n) },
    documentElement: { classList: { toggle: (_: string, on: boolean) => (dark.on = on) } },
  });
  return { ...(await import("./brand")), ...(await import("./theme")), dark, nodes, store };
}

afterEach(() => vi.unstubAllGlobals());

describe("palette", () => {
  it.each(colors)("matches the server for $color, dark $dark", (c) => {
    const { primary, on_primary, link, tint } = c;
    expect(palette(c.color, c.dark)).toEqual({ primary, on_primary, link, tint });
  });
});

describe("brand", () => {
  it("reads the page's tag", async () => {
    expect((await page(JSON.stringify(look))).brand()).toEqual(look);
  });

  it.each([null, "", "{broken", "[]", '{"name":3}'])("is mcp-forge's own look for %j", async (content) => {
    const b = (await page(content)).brand();
    expect(b).toMatchObject({ name: "mcp-forge", branded: false, logo: null, primary: null, theme: "choice" });
  });

  it("shows a saved brand without a reload", async () => {
    const p = await page(null);
    const seen: string[] = [];
    p.onBrand(() => seen.push(p.brand().name));
    p.setBrand({ ...look, theme: "light" });
    expect(seen).toEqual(["Harborline"]);
    expect(document.title).toBe("Harborline");
    expect(p.nodes.icon!.href).toBe("/brand/icon?v=1");
    expect(p.nodes["forge-brand-style"]!.textContent).toContain(":root{--primary:#17635a;--primary-foreground:#ffffff;");
    p.setBrand({ ...look, primary: null });
    expect(p.nodes["forge-brand-style"]!.textContent).toBe("");
  });
});

describe("the sign-in picture", () => {
  it("is never the one with mcp-forge on it once there is a name", async () => {
    const { signInPicture, DEFAULT_LOOK } = await page(null);
    expect(signInPicture(DEFAULT_LOOK, "stack.png")).toBe("stack.png");
    expect(signInPicture({ ...DEFAULT_LOOK, logo: "/brand/logo" }, "stack.png")).toBe("stack.png");
    expect(signInPicture(look, "stack.png")).toBeNull();
    expect(signInPicture({ ...look, name: "" }, "stack.png")).toBeNull();
    expect(signInPicture({ ...look, picture: "/brand/picture" }, "stack.png")).toBe("/brand/picture");
  });
});

describe("a fixed theme", () => {
  it("wins over the person's choice and the system's", async () => {
    const p = await page(JSON.stringify(look), "light");
    p.initTheme();
    expect(p.dark.on).toBe(true);
    const light = await page(JSON.stringify({ ...look, theme: "light" }), undefined, true);
    light.initTheme();
    expect(light.dark.on).toBe(false);
  });

  it("keeps the saved choice for later", async () => {
    const p = await page(JSON.stringify(look), "light");
    p.initTheme();
    expect(p.store.get("mcp-forge.theme")).toBe("light");
    p.setBrand({ ...look, theme: "choice" });
    expect(p.dark.on).toBe(false);
  });

  it("doesn't darken the sign-in pages", async () => {
    const p = await page(JSON.stringify(look));
    p.initTheme();
    const release = p.holdLight();
    expect(p.dark.on).toBe(false);
    release();
    expect(p.dark.on).toBe(true);
  });
});
