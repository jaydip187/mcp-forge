import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { clearOperatorTarget, setTarget } from "@/lib/target";
import { makeConsoleClient } from "./client";

describe("console client", () => {
  beforeEach(() => {
    vi.stubGlobal("sessionStorage", {
      getItem: (key: string) => (key === "forge-operator-token" ? "op_secret" : null),
      removeItem: () => {},
    });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    setTarget({ kind: "self" });
  });

  it("uses dashboard cookies and resets the gate on 401", async () => {
    const fetch = vi.fn(async (_url: string, _init?: RequestInit) =>
      new Response(JSON.stringify({ error: { code: "unauthorized", message: "Sign in." } }), { status: 401 }),
    );
    const onSignedOut = vi.fn();
    const client = makeConsoleClient({ fetch, onSignedOut });
    await expect(client.get("/tenants")).rejects.toMatchObject({ status: 401, message: "Sign in." });
    const [url, options] = fetch.mock.calls[0]!;
    expect(url).toBe("/operator/v1/tenants");
    expect(options?.credentials).toBe("same-origin");
    const headers = new Headers(options?.headers);
    expect(headers.has("Authorization")).toBe(false);
    expect(headers.get("X-Mcp-Forge")).toBe("1");
    expect(onSignedOut).toHaveBeenCalledOnce();
  });

  it.each(["tenant change", "sign-out"])("ignores an earlier console 401 after %s", async (event) => {
    const onSignedOut = vi.fn();
    let release!: (response: Response) => void;
    const client = makeConsoleClient({ fetch: () => new Promise((resolve) => (release = resolve)), onSignedOut });
    setTarget({ kind: "none" });
    const pending = client.get("/tenants");
    if (event === "sign-out") clearOperatorTarget();
    else setTarget({ kind: "operator", tenant: "acme" });
    release(new Response(null, { status: 401 }));
    await expect(pending).rejects.toMatchObject({ code: "target_changed" });
    expect(onSignedOut).not.toHaveBeenCalled();
  });

  it("sends json bodies and handles 204", async () => {
    const f = vi.fn(async (_u: string, _i?: RequestInit) => new Response(null, { status: 204 }));
    const c = makeConsoleClient({ fetch: f, onSignedOut: () => {} });
    expect(await c.send("PATCH", "/tenants/acme", { name: "Acme" })).toBeNull();
    const [, init] = f.mock.calls[0]!;
    expect(new Headers(init?.headers).get("X-Mcp-Forge")).toBe("1");
    expect(init?.method).toBe("PATCH");
    expect(init?.body).toBe(JSON.stringify({ name: "Acme" }));
    expect(new Headers(init?.headers).get("content-type")).toBe("application/json");
  });

  it("asks tunnels to skip their browser warning page", async () => {
    const f = vi.fn(async (_u: string, _i?: RequestInit) => new Response("{}", { status: 200 }));
    const c = makeConsoleClient({ fetch: f, onSignedOut: () => {} });
    await c.get("/whoami");
    expect(new Headers(f.mock.calls[0]![1]?.headers).get("ngrok-skip-browser-warning")).toBe("1");
  });

  it("refuses a successful answer that is not json", async () => {
    const f = vi.fn(async (_u: string, _i?: RequestInit) => new Response("You are about to visit … ERR_NGROK_6024", { status: 200 }));
    const c = makeConsoleClient({ fetch: f, onSignedOut: () => {} });
    await expect(c.get("/whoami")).rejects.toMatchObject({ status: 200, code: "not_json" });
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

import { assignmentBody, choiceProblem, projectBody, projectErrors, type ProjectForm } from "./addProject";
import { issueLines, needsPoll, overridePatch, publishSummary } from "./shared";

describe("add project form", () => {
  const ok: ProjectForm = { name: "Catalog", slug: "catalog", source: "empty", bundle: "", template: "", sourceId: "", version: null };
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
  it("assigns reviewed version", () => {
    const f = { ...ok, source: "existing" as const, sourceId: "p1", version: 2 };
    expect(projectErrors(f, [])).toEqual({});
    expect(assignmentBody(f)).toEqual({ source_id: "p1", version: 2, name: "Catalog", slug: "catalog" });
    expect(projectErrors({ ...f, version: null }, []).sourceId).toBeTruthy();
    expect(projectErrors({ ...f, sourceId: "" }, []).sourceId).toBeTruthy();
    expect(projectErrors(f, ["catalog"]).slug).toBeTruthy();
    expect(projectErrors({ ...f, slug: "Bad Slug" }, []).slug).toBeTruthy();
    expect(() => assignmentBody({ ...f, version: null })).toThrow();
  });
  it("says why a shared project can't be picked", () => {
    const p = { id: "p1", name: "Orders", slug: "orders", version: 1, assigned: false, secret_names: [] };
    expect(choiceProblem(p)).toBeNull();
    expect(choiceProblem({ ...p, version: null })).toMatch(/publish/i);
    expect(choiceProblem({ ...p, assigned: true })).toMatch(/already/i);
  });
});

describe("shared projects", () => {
  it("explains each kind of issue", () => {
    expect(issueLines(null)).toEqual([]);
    // Policy problems name a `path`, validation problems a `field`.
    expect(issueLines({ error: "not allowed", fields: [{ path: "tools[0]", message: "host x" }] })).toEqual(["not allowed", "tools[0]: host x"]);
    expect(issueLines({ error: "not allowed", fields: [{ field: "tools[0]", message: "host x isn't allowed" }] })).toEqual(["not allowed", "tools[0]: host x isn't allowed"]);
    expect(issueLines({ error: "reset these", overrides: [{ tool_key: "t", field: "description" }] })).toEqual(["reset these"]);
  });
  it("polls only while something is pending", () => {
    expect(needsPoll([{ status: "applied" }, { status: "failed" }, { status: "setup_required" }])).toBe(false);
    expect(needsPoll([{ status: "applied" }, { status: "pending" }])).toBe(true);
  });
  it("sends only the overrides that changed", () => {
    const now = { enabled: true, description: "a", tags: ["x"], response_shape: null, require_approval: false };
    expect(overridePatch(now, now)).toEqual({});
    expect(overridePatch(now, { ...now, enabled: false, tags: ["x", "y"], response_shape: ".id" })).toEqual({ enabled: false, tags: ["x", "y"], response_shape: ".id" });
    expect(overridePatch({ ...now, response_shape: ".id" }, { ...now, response_shape: null })).toEqual({ response_shape: null });
  });
  it("lists what a release changes", () => {
    const none = { added: [], updated: [], removed: [] };
    const changes = { tools: { added: ["a"], updated: ["b", "c"], removed: [] }, auth_configs: none, db_connections: none, resources: none, prompts: { added: [], updated: [], removed: ["p"] } };
    expect(publishSummary(changes)).toEqual([
      { label: "Tools", added: ["a"], updated: ["b", "c"], removed: [] },
      { label: "Prompts", added: [], updated: [], removed: ["p"] },
    ]);
  });
});

import { accessBody, accessErrors, fieldErrors, tenantBody, tenantErrors, type AccessForm, type TenantForm } from "./tenantForm";

describe("new tenant form", () => {
  const ok: TenantForm = { name: "Acme", slug: "acme", adminLogin: "ana@acme.example", externalRef: "" };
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
    expect(tenantBody({ ...ok, externalRef: "  " })).toEqual({ slug: "acme", name: "Acme", admin_login: "ana@acme.example" });
    expect(tenantBody({ ...ok, name: " Acme ", adminLogin: " ana ", externalRef: " crm-7 " })).toEqual({
      slug: "acme", name: "Acme", admin_login: "ana", external_ref: "crm-7",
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
