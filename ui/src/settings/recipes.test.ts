import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { RECIPES, SETUP_CONTEXT, VERIFY_WEBHOOK } from "./recipes";
import { parseSpec } from "./spec";

const { operations } = parseSpec(JSON.parse(readFileSync(new URL("../../../crates/server/src/hosted/openapi.json", import.meta.url), "utf8")));
const steps = (id: string) => RECIPES.find((r) => r.id === id)!.steps;

describe("MCP server guides", () => {
  it("covers the four jobs, in order", () => {
    expect(RECIPES.map((r) => r.id)).toEqual(["set-up", "keep-running", "roll-out", "get-notified"]);
    expect(steps("set-up").map((s) => s.opId)).toEqual([
      "create-tenant",
      "import-project",
      "set-secret",
      "patch-tool",
      "list-members",
      "create-access-key",
      "list-mcp-endpoints",
    ]);
    expect(steps("keep-running").map((s) => s.opId)).toEqual(["set-secret", "list-access-keys", "renew-access-key", "list-calls-by-slug"]);
    expect(steps("roll-out").map((s) => s.opId)).toEqual([
      "list-shared-projects",
      "preview-publish",
      "publish-shared-project",
      "list-assignments",
      "retry-assignment",
    ]);
    expect(steps("get-notified").map((s) => s.opId)).toEqual(["create-webhook"]);
  });

  it("takes the tenant to retry from the assignments, not from the page", () => {
    // The page usually has My projects chosen here, which has no assignments.
    expect(steps("roll-out").filter((s) => s.fromEarlier).map((s) => s.opId)).toEqual(["retry-assignment"]);
  });

  it("uses only endpoints that exist, with bodies they know", () => {
    for (const s of RECIPES.flatMap((r) => r.steps)) {
      const op = operations.find((o) => o.id === s.opId);
      expect(op, s.opId).toBeDefined();
      const names = op!.fields.map((f) => f.name);
      for (const k of Object.keys((s.body as object | undefined) ?? {})) expect(names, s.opId).toContain(k);
      for (const k of Object.keys(s.query ?? {})) expect(op!.params.map((p) => p.name), s.opId).toContain(k);
    }
  });

  it("sends the first administrator's email, which the server needs", () => {
    expect(steps("set-up")[0]!.body).toMatchObject({ admin_login: "alex", admin_email: "alex@acme.example" });
  });

  it("really imports, for the tenant it just created", () => {
    const [tenant, project] = steps("set-up");
    expect(project!.query).toEqual({ dry_run: "false" });
    expect(tenant!.body).toMatchObject({ slug: SETUP_CONTEXT.tenant });
    expect(project!.body).toMatchObject({ slug: SETUP_CONTEXT.project!.slug });
  });

  it("holds nothing that looks like a real credential", () => {
    expect(JSON.stringify([RECIPES, VERIFY_WEBHOOK])).not.toMatch(/(mcpop_|mcpf_|whsec_)[A-Za-z0-9]{6}/);
  });

  it("checks a signature the way the server makes it", async () => {
    const code = VERIFY_WEBHOOK.js.replace(/^import .*$/gm, "").replace("export function", "return function");
    const verify = new Function("createHmac", "timingSafeEqual", code)(createHmac, (await import("node:crypto")).timingSafeEqual) as (
      secret: string,
      header: string,
      body: string,
    ) => boolean;
    const t = Math.floor(Date.now() / 1000);
    const sign = (at: number, body: string) => `t=${at},v1=${createHmac("sha256", "whsec_test").update(`${at}.${body}`).digest("hex")}`;
    expect(verify("whsec_test", sign(t, "{}"), "{}")).toBe(true);
    expect(verify("whsec_test", sign(t, "{}"), '{"a":1}')).toBe(false);
    expect(verify("whsec_other", sign(t, "{}"), "{}")).toBe(false);
    expect(verify("whsec_test", sign(t - 3600, "{}"), "{}")).toBe(false);
    expect(verify("whsec_test", "nonsense", "{}")).toBe(false);
  });
});
