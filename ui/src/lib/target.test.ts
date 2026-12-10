import { describe, expect, it } from "vitest";

import { parseRoute, href } from "./router";
import { apiUrl, authHeaders, OPERATOR_TOKEN_KEY, setTarget, type Target } from "./target";

function memoryStore(init: Record<string, string> = {}) {
  const m = new Map<string, string>(Object.entries(init));
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

const SELF: Target = { kind: "self" };
const ACME: Target = { kind: "operator", tenant: "acme" };

describe("api target", () => {
  it("self_target_uses_api_and_csrf", () => {
    expect(apiUrl(SELF, "/projects")).toBe("/api/projects");
    const a = authHeaders(SELF, memoryStore());
    expect(a.headers["X-Mcp-Forge"]).toBe("1");
    expect(a.credentials).toBe("same-origin");
  });

  it("operator_target_uses_bearer_and_omits_credentials", () => {
    expect(apiUrl(ACME, "/projects/p1/tools")).toBe("/operator/v1/tenants/acme/api/projects/p1/tools");
    expect(apiUrl({ kind: "operator", tenant: "a b" }, "/info")).toBe("/operator/v1/tenants/a%20b/api/info");
    const a = authHeaders(ACME, memoryStore({ [OPERATOR_TOKEN_KEY]: "op_secret" }));
    expect(OPERATOR_TOKEN_KEY).toBe("forge-operator-token");
    expect(a.headers.Authorization).toBe("Bearer op_secret");
    expect(a.credentials).toBe("omit");
    expect(a.headers["X-Mcp-Forge"]).toBeUndefined();
  });

  it("bearer_never_sent_to_api", () => {
    // A token sitting in the tab must never reach the self-hosted API.
    const store = memoryStore({ [OPERATOR_TOKEN_KEY]: "op_secret" });
    const a = authHeaders(SELF, store);
    expect(Object.keys(a.headers).map((k) => k.toLowerCase())).not.toContain("authorization");
    expect(JSON.stringify(a)).not.toContain("op_secret");
    expect(apiUrl(SELF, "/info").startsWith("/api/")).toBe(true);
  });

  it("routes_parse_tenant_segment", () => {
    expect(parseRoute("#/t/acme/p/p1/tools")).toEqual({ name: "project", projectId: "p1", tab: "tools", tenant: "acme" });
    expect(parseRoute("#/t/acme/p/p1/tools/new-sql")).toEqual({ name: "tool", projectId: "p1", toolId: null, kind: "sql", tenant: "acme" });
    expect(parseRoute("#/t/acme")).toEqual({ name: "home", tenant: "acme" });
    // Self-hosted routes are unchanged: no tenant key at all.
    expect(parseRoute("#/p/p1/calls")).toEqual({ name: "project", projectId: "p1", tab: "calls" });
    expect(parseRoute("#/")).toEqual({ name: "home" });
    // Links follow the current target.
    setTarget(ACME);
    expect(href.project("p1", "audit")).toBe("#/t/acme/p/p1/audit");
    expect(href.home()).toBe("#/t/acme/");
    setTarget(SELF);
    expect(href.project("p1", "audit")).toBe("#/p/p1/audit");
    expect(href.home()).toBe("#/");
  });
});
