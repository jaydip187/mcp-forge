import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { fillPath, snippet } from "./examples";
import { parseSpec } from "./spec";

const { operations } = parseSpec(JSON.parse(readFileSync(new URL("../../../crates/server/src/hosted/openapi.json", import.meta.url), "utf8")));
const op = (id: string) => operations.find((o) => o.id === id)!;
const base = "https://mcp.example.com";
const ctx = { tenant: "acme", project: { id: "p-1", slug: "orders" } };

describe("API examples", () => {
  it("fills in the chosen tenant and project", () => {
    expect(fillPath("/t/{tenant}/p/{project}/k/{id}", ctx)).toBe("/t/acme/p/orders/k/{id}");
    expect(fillPath("/t/{tenant}/api/projects/{project_id}", ctx)).toBe("/t/acme/api/projects/p-1");
    expect(fillPath("/t/{tenant}/p/{project}", {})).toBe("/t/{tenant}/p/{project}");
    expect(fillPath("/t/{tenant}", { tenant: "a b/c" })).toBe("/t/a%20b%2Fc");
  });

  it("says the same in every language", () => {
    const o = op("create-access-key");
    const url = `${base}/operator/v1/tenants/acme/projects/orders/keys`;
    for (const lang of ["curl", "js", "python"] as const) {
      const s = snippet(lang, o, base, ctx);
      expect(s, lang).toContain(url);
      expect(s, lang).toContain("MCP_FORGE_TOKEN");
      expect(s, lang).toContain("claude-desktop");
      expect(s.toUpperCase(), lang).toContain("POST");
    }
  });

  it("sends no body or content type with a GET", () => {
    for (const lang of ["curl", "js", "python"] as const) {
      const s = snippet(lang, op("whoami"), base, {});
      expect(s.toLowerCase(), lang).not.toContain("content-type");
      expect(s, lang).not.toMatch(/-d |body:|json=/);
    }
  });

  it("quotes a body with an apostrophe for the shell", () => {
    const s = snippet("curl", op("set-secret"), base, ctx, { body: { value: "it's" } });
    expect(s).toContain(`"it'\\''s"`);
  });

  it("writes Python values as Python", () => {
    const s = snippet("python", op("patch-tool"), base, ctx, { body: { enabled: true, response_shape: null, tags: ["a"] } });
    expect(s).toContain('"enabled": True');
    expect(s).toContain('"response_shape": None');
  });

  it("adds the query a request needs, and any it is given", () => {
    expect(snippet("curl", op("list-calls-by-slug"), base, ctx)).toContain("/calls?project=orders");
    expect(snippet("curl", op("list-calls-by-slug"), base, {})).toContain("/calls?project={project}");
    expect(snippet("curl", op("import-project"), base, ctx, { query: { dry_run: "false" } })).toContain("/projects?dry_run=false");
  });

  it("sends a logo as a file", () => {
    for (const lang of ["curl", "js", "python"] as const) {
      const s = snippet(lang, op("set-logo"), base, ctx);
      expect(s, lang).toContain("logo.png");
      expect(s, lang).toContain("image/png");
    }
  });
});
