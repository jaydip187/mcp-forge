import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { forTab, parseSpec, search } from "./spec";

const raw = JSON.parse(readFileSync(new URL("../../../crates/server/src/hosted/openapi.json", import.meta.url), "utf8")) as object;
const { baseUrl, operations } = parseSpec({ ...raw, servers: [{ url: "https://mcp.example.com" }] });
const op = (id: string) => operations.find((o) => o.id === id)!;

describe("API catalogue", () => {
  it("reads every endpoint of the real description", () => {
    expect(baseUrl).toBe("https://mcp.example.com");
    expect(operations.length).toBeGreaterThan(110);
    for (const o of operations) {
      expect(o.name && o.description && o.category && o.responses.length, o.id).toBeTruthy();
      if (o.requestType === "application/json") expect(o.request, o.id).toBeDefined();
    }
  });

  it("puts every endpoint in exactly one tab", () => {
    const ids = (tab: "tenant-apis" | "project-apis") => forTab(operations, tab).flatMap((g) => g.operations.map((o) => o.id));
    const [t, p] = [ids("tenant-apis"), ids("project-apis")];
    expect([...t, ...p].sort()).toEqual(operations.map((o) => o.id).sort());
    expect(t).toContain("list-webhooks");
    expect(p).toContain("import-project");
    expect(p).toContain("list-approvals");
    expect(forTab(operations, "tenant-apis")[0]!.category).toBe("Tenants");
    expect(forTab(operations, "project-apis")[0]!.category).toBe("Projects");
  });

  it("reads permissions, parameters and body fields", () => {
    expect(op("whoami").scopes).toEqual([]);
    expect(op("set-secret").scopes).toEqual(["secrets:write"]);
    expect(op("publish-shared-project").scopes).toEqual(["tenants:read", "projects:write", "templates:write"]);
    expect(op("import-project").params.find((p) => p.name === "dry_run")).toMatchObject({ in: "query", required: false, default: "true" });
    // A body whose shape is shared between endpoints.
    expect(op("create-tool").fields.find((f) => f.name === "name")).toMatchObject({ type: "string", required: true });
    expect(op("set-logo").requestType).toBe("image/png");
  });

  it("finds endpoints by every word, in any case", () => {
    expect(search(operations, "SECRET restore").map((o) => o.id)).toContain("restore-secret");
    expect(search(operations, "restore spaceship")).toEqual([]);
    expect(search(operations, "  ")).toHaveLength(operations.length);
    expect(search(operations, "/webhooks").map((o) => o.id)).toContain("create-webhook");
  });

  it("refuses something that isn't an API description", () => {
    expect(() => parseSpec({})).toThrow();
    expect(() => parseSpec(null)).toThrow();
  });
});
