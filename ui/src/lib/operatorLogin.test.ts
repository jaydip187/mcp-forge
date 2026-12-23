import { afterEach, describe, expect, it, vi } from "vitest";

import { loginAddress, operatorPage, returnHash } from "./operatorLogin";

describe("operator sign-in address", () => {
  it("remembers the dashboard page", () => {
    const to = loginAddress("#/tenants/acme?tab=users&x=1");
    expect(to.startsWith("/operator/login?next=")).toBe(true);
    expect(returnHash(to.slice(to.indexOf("?")))).toBe("#/tenants/acme?tab=users&x=1");
  });

  it("has nothing to remember for the first page", () => {
    for (const h of ["", "#", "#/", "#x"]) expect(loginAddress(h)).toBe("/operator/login");
  });

  it("only goes back to a dashboard page", () => {
    for (const bad of ["https://evil.example", "//evil.example", "/x", "#", "#x", "javascript:alert(1)", ""]) {
      expect(returnHash(`?next=${encodeURIComponent(bad)}`)).toBe("");
    }
    expect(returnHash("")).toBe("");
    expect(returnHash("?next=%E0%A4%A")).toBe("");
  });

  it("knows its own pages", () => {
    expect(operatorPage("/operator/login")).toBe("login");
    expect(operatorPage("/operator/forgot-password")).toBe("forgot");
    for (const p of ["/", "/operator", "/operator/login/x"]) expect(operatorPage(p)).toBe("dashboard");
  });
});

describe("holdLight", () => {
  afterEach(() => vi.unstubAllGlobals());

  async function theme(saved: string | null, systemDark: boolean) {
    const classes = new Set<string>();
    const store = new Map(saved ? [["mcp-forge.theme", saved]] : []);
    let changed = () => {};
    vi.stubGlobal("window", { matchMedia: () => ({ matches: systemDark, addEventListener: (_: string, fn: () => void) => (changed = fn) }) });
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => store.set(k, v),
      removeItem: (k: string) => store.delete(k),
    });
    vi.stubGlobal("document", {
      documentElement: { classList: { toggle: (c: string, on: boolean) => (on ? classes.add(c) : classes.delete(c)) } },
    });
    vi.resetModules();
    const m = await import("./theme");
    m.initTheme();
    return { ...m, dark: () => classes.has("dark"), systemChanged: () => changed() };
  }

  it("shows light, then the saved choice again", async () => {
    for (const [saved, system] of [["dark", false], [null, true]] as const) {
      const t = await theme(saved, system);
      expect(t.dark()).toBe(true);
      const release = t.holdLight();
      expect(t.dark()).toBe(false);
      t.systemChanged();
      expect(t.dark()).toBe(false);
      expect(t.getTheme()).toBe(saved ?? "system");
      release();
      expect(t.dark()).toBe(true);
    }
  });

  it("lasts until everyone lets go, once each", async () => {
    const t = await theme("dark", false);
    const [a, b] = [t.holdLight(), t.holdLight()];
    a();
    a();
    expect(t.dark()).toBe(false);
    b();
    expect(t.dark()).toBe(true);
  });
});
