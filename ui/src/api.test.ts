import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { api, onSaved, operator, operatorSession, setUnauthorizedHandler } from "./api";
import { authHeaders, setTarget } from "./lib/target";

function expectCookies(options: RequestInit) {
  expect(options.credentials).toBe("same-origin");
  const headers = new Headers(options.headers);
  expect(headers.has("Authorization")).toBe(false);
  expect(headers.get("X-Mcp-Forge")).toBe("1");
}

const ok = (body: unknown) => new Response(JSON.stringify(body), { status: 200 });

describe("builder requests and the target", () => {
  beforeEach(() => {
    vi.stubGlobal("sessionStorage", {
      getItem: (key: string) => (key === "forge-operator-token" ? "op_secret" : null),
      removeItem: () => {},
    });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    setUnauthorizedHandler(() => {});
    setTarget({ kind: "self" });
  });

  it("keeps a missing dashboard record distinct from a stale request", async () => {
    vi.stubGlobal("fetch", async () => new Response(null, { status: 404 }));
    setTarget({ kind: "operator", tenant: "first" });
    await expect(api.getProject("gone")).rejects.toMatchObject({ status: 404 });
    const pending = api.getTool("one", "gone");
    setTarget({ kind: "operator", tenant: "second" });
    await expect(pending).rejects.toMatchObject({ status: 0, code: "target_changed" });
  });

  it("keeps the reference of an internal error in every client", async () => {
    const error = { code: "internal", message: "Broke", reference: "A7F3K2QX" };
    const headers = { "X-Error-Reference": "A7F3K2QX" };
    vi.stubGlobal("fetch", async () => new Response(JSON.stringify({ error }), { status: 500, headers }));
    for (const call of [api.getProject("x"), api.exportBundle("x"), operatorSession.status()])
      await expect(call).rejects.toMatchObject({ status: 500, reference: "A7F3K2QX" });
  });

  it("uses dashboard cookies in both clients", async () => {
    const fetch = vi.fn(async (_url: string, _options: RequestInit) => ok([]));
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "operator", tenant: "acme" });
    await api.listProjects();
    await operator.tenants();
    expect(fetch.mock.calls.map(([url]) => url)).toEqual([
      "/operator/v1/tenants/acme/api/projects",
      "/operator/v1/tenants?limit=100",
    ]);
    for (const [, options] of fetch.mock.calls) expectCookies(options);
  });

  it("logs in, restores and ends a dashboard session on the operator origin", async () => {
    const who = { account_id: "a1", name: "Ada", scopes: ["projects:write"], home_tenant: "home" };
    const fetch = vi.fn(async (url: string, _options: RequestInit) =>
      url.endsWith("/logout") ? new Response(null, { status: 204 }) : ok(who),
    );
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "none" });
    await expect(operatorSession.login("Ada", " password ")).resolves.toEqual(who);
    await expect(operatorSession.status()).resolves.toEqual(who);
    await expect(operatorSession.logout()).resolves.toBeUndefined();
    expect(fetch.mock.calls.map(([url, options]) => [url, options.method])).toEqual([
      ["/operator/auth/login", "POST"],
      ["/operator/auth/session", "GET"],
      ["/operator/auth/logout", "POST"],
    ]);
    for (const [, options] of fetch.mock.calls) expectCookies(options);
    expect(fetch.mock.calls[0]![1].body).toBe(JSON.stringify({ username: "Ada", password: " password " }));
    expect(fetch.mock.calls[1]![1].body).toBeUndefined();
    expect(fetch.mock.calls[2]![1].body).toBeUndefined();
  });

  it.each([
    [200, "<html>proxy warning</html>"],
    [200, JSON.stringify({ ok: true })],
    [401, JSON.stringify({ error: { code: "unauthorized" } })],
  ] as const)("rejects unconfirmed logout responses (%i, %s)", async (status, body) => {
    vi.stubGlobal("fetch", async () => new Response(body, { status }));
    await expect(operatorSession.logout()).rejects.toMatchObject({ status, code: "logout_unconfirmed" });
  });

  it("distinguishes an expired session from downtime and leaves login errors on the form", async () => {
    const reset = vi.fn();
    setUnauthorizedHandler(reset);
    const fetch = vi.fn()
      .mockResolvedValueOnce(new Response(null, { status: 401 }))
      .mockResolvedValueOnce(new Response(null, { status: 503 }))
      .mockResolvedValueOnce(new Response(JSON.stringify({ error: { code: "invalid_credentials", message: "Wrong username or password." } }), { status: 401 }));
    vi.stubGlobal("fetch", fetch);
    await expect(operatorSession.status()).rejects.toMatchObject({ status: 401 });
    await expect(operatorSession.status()).rejects.toMatchObject({ status: 503 });
    await expect(operatorSession.login("Ada", "wrong")).rejects.toMatchObject({ status: 401, code: "invalid_credentials" });
    expect(reset).not.toHaveBeenCalled();
  });

  it("rejects a missing session identity instead of opening the dashboard", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => ok({})));
    await expect(operatorSession.status()).rejects.toMatchObject({ code: "invalid_identity" });
  });

  it("discards a delayed management call after switching tenants", async () => {
    const reset = vi.fn();
    setUnauthorizedHandler(reset);
    let release!: (r: Response) => void;
    vi.stubGlobal("fetch", () => new Promise<Response>((resolve) => (release = resolve)));
    setTarget({ kind: "operator", tenant: "acme" });
    const pending = operator.tenants();
    setTarget({ kind: "operator", tenant: "other" });
    release(new Response(null, { status: 401 }));
    await expect(pending).rejects.toMatchObject({ code: "target_changed" });
    expect(reset).not.toHaveBeenCalled();
  });

  it("resets the gate on a tenant or management 401 and discards stale results after re-login", async () => {
    const reset = vi.fn(() => setTarget({ kind: "none" }));
    setUnauthorizedHandler(reset);
    let release!: (r: Response) => void;
    const fetch = vi.fn()
      .mockReturnValueOnce(new Promise<Response>((resolve) => (release = resolve)))
      .mockResolvedValueOnce(new Response(null, { status: 401 }))
      .mockResolvedValueOnce(new Response(null, { status: 401 }));
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "operator", tenant: "acme" });
    const oldProjects = api.listProjects();
    await expect(api.info()).rejects.toMatchObject({ status: 401 });
    expect(reset).toHaveBeenCalledTimes(1);
    setTarget({ kind: "operator", tenant: "acme" });
    release(ok([{ id: "old" }]));
    await expect(oldProjects).rejects.toMatchObject({ code: "target_changed" });
    await expect(operator.tenants()).rejects.toMatchObject({ status: 401 });
    expect(reset).toHaveBeenCalledTimes(2);
  });

  it("call_started_under_tenant_is_refused_after_switching_tenant", async () => {
    let release!: (r: Response) => void;
    const fetch = vi.fn((_url: string, _init?: RequestInit) => new Promise<Response>((r) => (release = r)));
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "operator", tenant: "a" });
    const chain = api.getProject("p1").then(() => api.updateProject("p1", { name: "x" }));
    setTarget({ kind: "operator", tenant: "b" });
    release(ok({ id: "p1" }));
    await expect(chain).rejects.toMatchObject({ code: "target_changed" });
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(fetch.mock.calls[0]?.[0]).toBe("/operator/v1/tenants/a/api/projects/p1");
  });

  it("call_started_under_tenant_never_falls_back_to_api", async () => {
    let release!: (r: Response) => void;
    const fetch = vi.fn((_url: string, _init?: RequestInit) => new Promise<Response>((r) => (release = r)));
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "operator", tenant: "a" });
    const chain = api.getProject("p1").then(() => api.updateProject("p1", { name: "x" }));
    // Leaving the tenant in operator mode: no target, not self.
    setTarget({ kind: "none" });
    release(ok({ id: "p1" }));
    await expect(chain).rejects.toMatchObject({ code: "target_changed" });
    await expect(api.listProjects()).rejects.toMatchObject({ code: "no_target" });
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("tells_listeners_about_saved_changes_only", async () => {
    setTarget({ kind: "operator", tenant: "acme" });
    const seen = vi.fn();
    const stop = onSaved(seen);
    vi.stubGlobal("fetch", async () => new Response("[]", { status: 200 }));
    await api.listProjects();
    expect(seen).not.toHaveBeenCalled();
    await api.deleteTool("p1", "t1");
    expect(seen).toHaveBeenCalledTimes(1);
    vi.stubGlobal("fetch", async () => new Response("{}", { status: 422 }));
    await expect(api.deleteTool("p1", "t1")).rejects.toMatchObject({ status: 422 });
    stop();
    vi.stubGlobal("fetch", async () => new Response("[]", { status: 200 }));
    await api.deleteTool("p1", "t1");
    expect(seen).toHaveBeenCalledTimes(1);
  });

  it("operator_calls_ask_tunnels_to_skip_their_warning_page", () => {
    const a = authHeaders("operator");
    expect(a.headers["ngrok-skip-browser-warning"]).toBe("1");
  });

  it("operator_whoami_refuses_a_page_that_is_not_json", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("You are about to visit … ERR_NGROK_6024", { status: 200 })));
    await expect(operator.whoami()).rejects.toMatchObject({ status: 200, code: "not_json" });
  });

  it("builder_call_refuses_a_page_that_is_not_json", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("<html>proxy</html>", { status: 200 })));
    setTarget({ kind: "operator", tenant: "acme" });
    await expect(api.listProjects()).rejects.toMatchObject({ status: 200, code: "not_json" });
  });
});
