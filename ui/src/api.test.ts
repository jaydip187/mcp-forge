import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { api } from "./api";
import { authHeaders, OPERATOR_TOKEN_KEY, setTarget } from "./lib/target";

function memoryStore(init: Record<string, string> = {}) {
  const m = new Map<string, string>(Object.entries(init));
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

const ok = (body: unknown) => new Response(JSON.stringify(body), { status: 200 });

describe("builder requests and the target", () => {
  beforeEach(() => {
    vi.stubGlobal("sessionStorage", memoryStore({ [OPERATOR_TOKEN_KEY]: "op_secret" }));
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    setTarget({ kind: "self" });
  });

  it("operator_request_uses_tenant_url_and_omits_credentials", async () => {
    const fetch = vi.fn(async () => ok([]));
    vi.stubGlobal("fetch", fetch);
    setTarget({ kind: "operator", tenant: "acme" });
    await api.listProjects();
    const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("/operator/v1/tenants/acme/api/projects");
    expect(init.credentials).toBe("omit");
    expect((init.headers as Record<string, string>).Authorization).toBe("Bearer op_secret");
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

  it("no_empty_bearer_without_token", () => {
    const a = authHeaders({ kind: "operator", tenant: "acme" }, memoryStore());
    expect(a.headers.Authorization).toBeUndefined();
    expect(a.credentials).toBe("omit");
  });
});
