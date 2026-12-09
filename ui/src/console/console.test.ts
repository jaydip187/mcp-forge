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

import { accessBody, accessErrors, fieldErrors, tenantBody, tenantErrors, type AccessForm, type TenantForm } from "./tenantForm";

describe("new tenant form", () => {
  const ok: TenantForm = { name: "Acme", slug: "acme", adminLogin: "ana@acme.example", externalRef: "", subdomainEnabled: true };
  it("reserved_slug_flagged", () => {
    expect(tenantErrors(ok)).toEqual({});
    for (const s of ["admin", "api", "auth", "console", "mcp", "oauth", "operator", "static", "t", "www"])
      expect(tenantErrors({ ...ok, slug: s }).slug).toMatch(/reserved/);
    expect(tenantErrors({ ...ok, slug: "Bad Slug" }).slug).toBeTruthy();
    expect(tenantErrors({ ...ok, slug: "a".repeat(65) }).slug).toBeTruthy();
    expect(tenantErrors({ ...ok, slug: "www-2" }).slug).toBeUndefined();
  });
  it("bad_login_flagged", () => {
    expect(tenantErrors({ ...ok, adminLogin: "a\u0007b" }).admin_login).toBeTruthy();
    expect(tenantErrors({ ...ok, adminLogin: "x".repeat(255) }).admin_login).toBeTruthy();
    expect(tenantErrors({ ...ok, adminLogin: ` ${"x".repeat(254)} ` }).admin_login).toBeUndefined();
    expect(tenantErrors({ ...ok, adminLogin: "not an email" }).admin_login).toBeUndefined();
    expect(tenantErrors({ ...ok, name: " " }).name).toBeTruthy();
  });
  it("first_admin_login_required", () => {
    expect(tenantErrors({ ...ok, adminLogin: "" }).admin_login).toMatch(/Required/);
    expect(tenantErrors({ ...ok, adminLogin: "   " }).admin_login).toMatch(/Required/);
  });
  it("blank_optional_fields_omitted", () => {
    expect(tenantBody({ ...ok, externalRef: "  " })).toEqual({ slug: "acme", name: "Acme", admin_login: "ana@acme.example", subdomain_enabled: true });
    expect(tenantBody({ ...ok, name: " Acme ", adminLogin: " ana ", externalRef: " crm-7 ", subdomainEnabled: false })).toEqual({
      slug: "acme", name: "Acme", admin_login: "ana", external_ref: "crm-7", subdomain_enabled: false,
    });
  });
});

describe("access card", () => {
  const ok: AccessForm = { oauth: true, externalJwt: true, apiKey: false, keyMaxDays: "" };
  it("key_cap_range", () => {
    expect(accessErrors(ok)).toEqual({});
    for (const v of ["1", "3650", " 90 "]) expect(accessErrors({ ...ok, keyMaxDays: v })).toEqual({});
    for (const v of ["0", "3651", "1.5", "-3", "ten"]) expect(accessErrors({ ...ok, keyMaxDays: v }).keyMaxDays).toBeTruthy();
    expect(accessBody(ok)).toEqual({ policy: { inbound: { oauth: true, external_jwt: true, api_key: false, key_max_days: null } } });
    expect(accessBody({ ...ok, apiKey: true, keyMaxDays: "90" }).policy.inbound).toMatchObject({ api_key: true, key_max_days: 90 });
  });
  it("maps server field errors onto form fields", () => {
    expect(fieldErrors([{ field: "inbound.key_max_days", message: "must be between 1 and 3650" }, { field: "slug", message: "is a reserved name" }], { key_max_days: "keyMaxDays" })).toEqual({
      keyMaxDays: "must be between 1 and 3650", slug: "is a reserved name",
    });
  });
});
