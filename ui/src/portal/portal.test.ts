import { describe, expect, it, vi } from "vitest";

import { connectSnippets } from "./snippets";
import { makeClient, PortalError } from "./client";
import { href, parseHash, visiblePages } from "./routes";
import { needsUserCheck, testResult } from "./userCheck";
import { brandStyle, pageTitle } from "./branding";

function fakeFetch(status: number, body: unknown) {
  return vi.fn(async (_url: string, _init?: RequestInit) =>
    new Response(body === undefined ? null : JSON.stringify(body), {
      status,
      headers: { "content-type": "application/json" },
    }),
  );
}

describe("portal api client", () => {
  it("sends csrf on writes", async () => {
    const f = fakeFetch(200, { ok: true });
    const c = makeClient({ base: "/t/acme", fetch: f, onSignedOut: () => {} });
    c.setCsrf("tok-123");
    await c.get("/projects");
    await c.send("PATCH", "/projects/crm/tools/x", { enabled: true });
    const [getUrl, getInit] = f.mock.calls[0]!;
    expect(getUrl).toBe("/t/acme/portal/api/projects");
    expect(new Headers(getInit?.headers).get("x-csrf-token")).toBeNull();
    const [, patchInit] = f.mock.calls[1]!;
    const h = new Headers(patchInit?.headers);
    expect(h.get("x-csrf-token")).toBe("tok-123");
    expect(h.get("content-type")).toBe("application/json");
    expect(patchInit?.body).toBe(JSON.stringify({ enabled: true }));
    expect(patchInit?.credentials).toBe("same-origin");
  });

  it("uploads files as raw bytes with their type", async () => {
    const f = fakeFetch(204, undefined);
    const c = makeClient({ base: "", fetch: f, onSignedOut: () => {} });
    c.setCsrf("tok-9");
    const logo = new Blob([new Uint8Array([0x89, 0x50])], { type: "image/png" });
    await c.send("PUT", "/branding/logo", logo);
    const [url, init] = f.mock.calls[0]!;
    expect(url).toBe("/portal/api/branding/logo");
    const h = new Headers(init?.headers);
    expect(h.get("content-type")).toBe("image/png");
    expect(h.get("x-csrf-token")).toBe("tok-9");
    expect(init?.body).toBe(logo);
  });

  it("redirects to login on signed_out", async () => {
    const f = fakeFetch(401, { error: { code: "signed_out", login: "/auth/login?next=%2F" } });
    const onSignedOut = vi.fn();
    const c = makeClient({ base: "", fetch: f, onSignedOut });
    await expect(c.get("/session")).rejects.toBeInstanceOf(PortalError);
    expect(onSignedOut).toHaveBeenCalledWith("/auth/login?next=%2F");
  });

  it("turns API errors into messages", async () => {
    const f = fakeFetch(409, { error: { code: "conflict", message: "you can't remove yourself" } });
    const c = makeClient({ base: "", fetch: f, onSignedOut: () => {} });
    await expect(c.send("DELETE", "/members/x")).rejects.toMatchObject({
      status: 409,
      code: "conflict",
      message: "you can't remove yourself",
    });
  });

  it("returns null for 204", async () => {
    const f = fakeFetch(204, undefined);
    const c = makeClient({ base: "", fetch: f, onSignedOut: () => {} });
    expect(await c.send("DELETE", "/keys/1")).toBeNull();
  });
});

describe("connect snippets", () => {
  it("use the server URL and never a secret", () => {
    const url = "https://acme.mcp.example.com/mcp/crm";
    const s = connectSnippets("crm", url);
    expect(s.map((x) => x.id)).toEqual(["claude", "claude-code", "vscode", "json"]);
    for (const x of s) {
      expect(x.code).toContain(url);
      expect(x.code).not.toMatch(/Bearer|mcpf_|token/i);
    }
    expect(s[1]!.code).toBe("claude mcp add --transport http crm https://acme.mcp.example.com/mcp/crm");
  });
});

describe("routes", () => {
  it("parses hashes", () => {
    expect(parseHash("")).toEqual({ page: "overview" });
    expect(parseHash("#/servers")).toEqual({ page: "servers" });
    expect(parseHash("#/servers/crm")).toEqual({ page: "server", slug: "crm" });
    expect(parseHash("#/servers/a%20b")).toEqual({ page: "server", slug: "a b" });
    expect(parseHash("#/nonsense")).toEqual({ page: "overview" });
    expect(parseHash("#/connections")).toEqual({ page: "connections" });
    expect(parseHash("#/domains")).toEqual({ page: "domains" });
    expect(href({ page: "connections" })).toBe("#/connections");
  });

  it("shows Approvals after the servers when the session offers it", () => {
    expect(parseHash("#/approvals")).toEqual({ page: "approvals" });
    expect(visiblePages(["overview", "calls", "approvals", "servers"]).map((p) => p.id)).toEqual(["overview", "servers", "approvals", "calls"]);
    expect(visiblePages(["overview", "servers"]).some((p) => p.id === "approvals")).toBe(false);
  });

  it("routes Branding for admins", () => {
    expect(parseHash("#/branding")).toEqual({ page: "branding" });
    expect(visiblePages(["overview", "branding"]).map((p) => p.id)).toEqual(["overview", "branding"]);
  });

  it("lists Domains last, for admins only", () => {
    expect(visiblePages(["overview", "domains"]).map((p) => p.id)).toEqual(["overview", "domains"]);
    expect(visiblePages(["overview", "servers"]).some((p) => p.id === "domains")).toBe(false);
  });

  it("shows Connections to everyone the server allows", () => {
    expect(visiblePages(["overview", "servers", "connections", "apps", "calls"]).map((p) => p.id)).toEqual([
      "overview",
      "servers",
      "connections",
      "apps",
      "calls",
    ]);
  });

  it("hides admin pages from members", () => {
    expect(visiblePages(["overview", "servers", "apps", "calls"]).map((p) => p.id)).toEqual([
      "overview",
      "servers",
      "apps",
      "calls",
    ]);
    expect(visiblePages(["overview", "servers", "secrets", "members", "keys", "apps", "calls"]).length).toBe(7);
  });
});

import { projectsValue, removalWarning } from "./confirm";

describe("member project reach", () => {
  it("is null for every server and the chosen slugs otherwise", () => {
    expect(projectsValue(true, ["crm"])).toBeNull();
    expect(projectsValue(false, ["crm", "billing"])).toEqual(["crm", "billing"]);
    expect(projectsValue(false, [])).toEqual([]);
  });
});

describe("removal warnings", () => {
  it("name what breaks", () => {
    expect(removalWarning("secret", "key", ["crm", "billing"])).toBe(
      "Tools on crm and billing stop working until key is set again. Its value can't be recovered.",
    );
    expect(removalWarning("secret", "key", [])).toBe("No server uses key. Its value can't be recovered.");
    expect(removalWarning("key", "ci", [])).toBe("Programs using ci lose access at once.");
    expect(removalWarning("member", "bob@acme.test", [])).toBe(
      "bob@acme.test loses access to this workspace.",
    );
  });
});

describe("branding", () => {
  it("maps colours onto the theme", () => {
    expect(brandStyle({ primary_color: "#112233", accent_color: "#aabbcc" })).toEqual({
      "--primary": "#112233",
      "--sidebar-primary": "#112233",
      "--primary-foreground": "#ffffff",
      "--sidebar-primary-foreground": "#ffffff",
      "--brand": "#112233",
      "--brand-2": "#aabbcc",
      // The accent is too pale for a ring on white (under 3:1), so the primary keeps it.
      "--ring": "#112233",
    });
    expect(brandStyle({ primary_color: null, accent_color: null })).toEqual({});
  });

  it("keeps button text readable on any primary colour", () => {
    // Dark brand colours get white text, light ones dark text.
    expect(brandStyle({ primary_color: "#0a7c59", accent_color: null })["--primary-foreground"]).toBe("#ffffff");
    expect(brandStyle({ primary_color: "#ffd166", accent_color: null })["--primary-foreground"]).toBe("#1b1500");
    expect(brandStyle({ primary_color: "#ffffff", accent_color: null })["--sidebar-primary-foreground"]).toBe("#1b1500");
  });

  it("tints links and focus with the primary colour, unless it's too light to see", () => {
    expect(brandStyle({ primary_color: "#0a7c59", accent_color: null })).toMatchObject({ "--brand": "#0a7c59", "--ring": "#0a7c59" });
    const pale = brandStyle({ primary_color: "#fffbe6", accent_color: null });
    expect(pale["--primary"]).toBe("#fffbe6");
    expect(pale["--primary-foreground"]).toBe("#1b1500");
    expect(pale["--brand"]).toBeUndefined();
    expect(pale["--ring"]).toBeUndefined();
  });

  it("uses the accent for focus rings when it shows on the page", () => {
    expect(brandStyle({ primary_color: "#112233", accent_color: "#c2185b" })["--ring"]).toBe("#c2185b");
  });

  it("in dark mode, keeps the theme's links and rings when the brand is too dark to see", () => {
    const navy = brandStyle({ primary_color: "#1e3a8a", accent_color: "#1e3a8a" }, true);
    expect(navy["--primary"]).toBe("#1e3a8a");
    expect(navy["--brand"]).toBeUndefined();
    expect(navy["--ring"]).toBeUndefined();
    const pale = brandStyle({ primary_color: "#fffbe6", accent_color: null }, true);
    expect(pale).toMatchObject({ "--brand": "#fffbe6", "--ring": "#fffbe6" });
  });

  it("ignores anything that isn't #rrggbb", () => {
    expect(brandStyle({ primary_color: "red; background:url(x)", accent_color: "#12345" })).toEqual({});
  });
});

import { canBuild } from "./selfService";

describe("self-service", () => {
  it("is offered to admins whose provider turned it on", () => {
    expect(canBuild({ role: "admin", self_service: { http_tools: true, db_connections: false } })).toBe(true);
    expect(canBuild({ role: "admin", self_service: { http_tools: false, db_connections: true } })).toBe(true);
    expect(canBuild({ role: "admin", self_service: { http_tools: false, db_connections: false } })).toBe(false);
    expect(canBuild({ role: "member", self_service: null })).toBe(false);
  });
});

describe("page title", () => {
  it("prefers the look's name, whichever loads first", () => {
    expect(pageTitle({ name: "Acme AI Hub", tenant: null }, "Acme")).toBe("Acme AI Hub");
    expect(pageTitle({ name: "Acme AI Hub", tenant: null }, null)).toBe("Acme AI Hub");
    expect(pageTitle({ name: "Harborline", tenant: "Acme" }, "Acme")).toBe("Acme · Harborline");
    expect(pageTitle({ name: "", tenant: null }, "Acme")).toBe("Acme");
    expect(pageTitle(null, "Acme")).toBe("Acme");
    expect(pageTitle(null, null)).toBe("Workspace");
  });
});

import { connectSnippet, verifySnippet, type VerifyInfo } from "./snippets";
import { expiresAt, expiryHint, inDays } from "./keyLife";

describe("key connect snippets", () => {
  const url = "https://acme.mcp.example.com/mcp/crm";

  it("curl_snippet_lists_tools", () => {
    const s = connectSnippet("curl", url);
    expect(s).toMatch(/^curl /);
    expect(s).toContain(url);
    expect(s).toContain('"method":"tools/list"');
    expect(s).toContain("Authorization: Bearer mcpf_YOUR_KEY");
  });

  it("snippet_never_invents_secret", () => {
    for (const kind of ["curl", "claude-desktop", "generic-json"] as const) {
      const placeholder = connectSnippet(kind, url);
      expect(placeholder).toContain(url);
      // The only key-like text is the placeholder.
      expect(placeholder.match(/mcpf_\w+/g)).toEqual(expect.arrayContaining(["mcpf_YOUR_KEY"]));
      expect(new Set(placeholder.match(/mcpf_\w+/g))).toEqual(new Set(["mcpf_YOUR_KEY"]));
      const real = connectSnippet(kind, url, "mcpf_abc123XYZ");
      expect(real).toContain("mcpf_abc123XYZ");
      expect(real).not.toContain("mcpf_YOUR_KEY");
    }
  });
});

describe("verify snippets", () => {
  const v: VerifyInfo = {
    tool: "lookup",
    enabled: true,
    jwks_url: "https://mcp.example.com/.well-known/jwks.json",
    issuer: "https://mcp.example.com",
    audience: "https://crm.internal.example",
    header: "X-Forge-Identity",
    ttl_secs: 60,
    claims: [],
  };

  it("verify_snippet_has_jwks_issuer_audience_header", () => {
    for (const lang of ["node", "python", "go", "rust", "java"] as const) {
      const s = verifySnippet(lang, v);
      expect(s, lang).toContain(v.jwks_url);
      expect(s, lang).toContain(v.issuer);
      expect(s, lang).toContain(v.audience);
      expect(s, lang).toContain(v.header);
      expect(s, lang).toContain("sample");
    }
  });
});

describe("key lifetime", () => {
  const now = new Date("2026-12-10T00:00:00Z");

  it("turns days into an expiry", () => {
    expect(expiresAt("30", now)).toBe("2027-01-09T00:00:00.000Z");
    expect(expiresAt("", now)).toBeNull();
    expect(expiresAt("  ", now)).toBeNull();
  });

  it("says what a blank lifetime means", () => {
    expect(expiryHint(null)).toBe("Leave blank for a key that doesn't expire.");
    expect(expiryHint(90)).toBe("At most 90 days. Leave blank and the key lasts 90 days, your provider's limit.");
  });

  it("counts days left", () => {
    expect(inDays(null, now)).toBe("Never expires");
    expect(inDays("2026-12-13T00:00:00Z", now)).toBe("Expires in 3 days");
    expect(inDays("2026-12-10T12:00:00Z", now)).toBe("Expires today");
    expect(inDays("2026-12-09T00:00:00Z", now)).toBe("Expired");
  });
});

describe("tenant-auth routes", () => {
  it("routes the new admin pages", () => {
    for (const p of ["users", "access", "connect", "verify"]) expect(parseHash(`#/${p}`)).toEqual({ page: p });
    expect(visiblePages(["overview", "servers", "apps", "calls"]).some((p) => ["users", "access", "connect", "verify"].includes(p.id))).toBe(false);
  });
});

describe("user check", () => {
  it("has its own page for administrators", () => {
    expect(parseHash("#/user-check")).toEqual({ page: "user-check" });
    expect(href({ page: "user-check" })).toBe("#/user-check");
    expect(visiblePages(["users", "user-check"]).map((n) => n.label)).toEqual(["Users", "User check"]);
    expect(visiblePages(["servers"]).map((n) => n.id)).not.toContain("user-check");
  });

  it("warns until an address is saved, and only those who can save one", () => {
    expect(needsUserCheck({ user_check_missing: true }, null)).toBe(true);
    expect(needsUserCheck({ user_check_missing: false }, null)).toBe(false);
    expect(needsUserCheck({}, null)).toBe(false);
    // Saved or turned off since the page was opened.
    expect(needsUserCheck({ user_check_missing: true }, true)).toBe(false);
    expect(needsUserCheck({ user_check_missing: false }, false)).toBe(true);
  });

  it("says what a test found", () => {
    expect(testResult("ana@x.io", { exists: true })).toEqual({ ok: true, text: "ana@x.io exists in your system." });
    expect(testResult("ana@x.io", { exists: false })).toEqual({ ok: true, text: "ana@x.io isn't in your system." });
    expect(testResult("ana@x.io", { exists: null, reason: "could not connect" })).toEqual({ ok: false, text: "No answer: could not connect." });
  });
});
