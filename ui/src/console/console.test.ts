import { describe, expect, it, vi } from "vitest";

import { makeConsoleClient } from "./client";

function memoryStore() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

describe("console client", () => {
  it("sends bearer and forgets token on 401", async () => {
    const store = memoryStore();
    let status = 200;
    const f = vi.fn(async (_u: string, _i?: RequestInit) =>
      new Response(JSON.stringify(status === 200 ? { items: [] } : { error: { code: "unauthorized", message: "bad token" } }), { status }),
    );
    const onSignedOut = vi.fn();
    const c = makeConsoleClient({ fetch: f, storage: store, onSignedOut });
    expect(c.signedIn()).toBe(false);
    c.signIn("mcpo_secret");
    expect(c.signedIn()).toBe(true);
    await c.get("/tenants");
    const [url, init] = f.mock.calls[0]!;
    expect(url).toBe("/operator/v1/tenants");
    expect(new Headers(init?.headers).get("authorization")).toBe("Bearer mcpo_secret");
    status = 401;
    await expect(c.get("/tenants")).rejects.toMatchObject({ status: 401, message: "bad token" });
    expect(c.signedIn()).toBe(false);
    expect(store.getItem("forge-operator-token")).toBeNull();
    expect(onSignedOut).toHaveBeenCalled();
  });

  it("sends json bodies and handles 204", async () => {
    const f = vi.fn(async (_u: string, _i?: RequestInit) => new Response(null, { status: 204 }));
    const c = makeConsoleClient({ fetch: f, storage: memoryStore(), onSignedOut: () => {} });
    c.signIn("t");
    expect(await c.send("PATCH", "/tenants/acme", { name: "Acme" })).toBeNull();
    const [, init] = f.mock.calls[0]!;
    expect(init?.method).toBe("PATCH");
    expect(init?.body).toBe(JSON.stringify({ name: "Acme" }));
    expect(new Headers(init?.headers).get("content-type")).toBe("application/json");
  });
});

import { embedBody, embedErrors, type EmbedForm } from "./embed";

describe("embed link form", () => {
  const ok: EmbedForm = { subject: "u-1", email: "ana@example.com", name: "Ana", role: "member", ttl: 120, returnTo: "/servers" };
  it("accepts a good form and sends only what was filled in", () => {
    expect(embedErrors(ok)).toEqual({});
    expect(embedBody({ ...ok, email: " ", name: "", returnTo: "" })).toEqual({ subject: "u-1", role: "member", ttl_secs: 120 });
  });
  it("names each bad field", () => {
    expect(Object.keys(embedErrors({ ...ok, subject: " ", email: "nope", returnTo: "//evil.example" })).sort()).toEqual(["email", "returnTo", "subject"]);
    expect(embedErrors({ ...ok, email: "a@b" }).email).toBeTruthy();
  });
});

import { projectBody, projectErrors, type ProjectForm } from "./addProject";

describe("add project form", () => {
  const ok: ProjectForm = { name: "Catalog", slug: "catalog", source: "empty", bundle: "", template: "" };
  it("accepts a good form and starts empty with a valid bundle", () => {
    expect(projectErrors(ok, [])).toEqual({});
    expect(projectBody(ok)).toEqual({ slug: "catalog", name: "Catalog", bundle: "version: 1\ntools: []\n" });
  });
  it("names each problem", () => {
    expect(Object.keys(projectErrors({ ...ok, name: " ", slug: "Bad Slug", source: "bundle" }, [])).sort()).toEqual(["bundle", "name", "slug"]);
    expect(projectErrors(ok, ["catalog"]).slug).toMatch(/already/);
    expect(projectErrors({ ...ok, source: "template" }, []).template).toBeTruthy();
    expect(projectBody({ ...ok, source: "template", template: "crm" })).toEqual({ slug: "catalog", name: "Catalog", template: "crm" });
  });
});
