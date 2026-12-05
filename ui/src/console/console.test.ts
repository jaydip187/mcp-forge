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
