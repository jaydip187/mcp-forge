import { describe, expect, it } from "vitest";

import { PAYLOAD_PEOPLE, payloadExample } from "@/lib/payload";
import type { VerifyInfo } from "@/lib/verify";

const v: VerifyInfo = {
  tool: "get_order",
  enabled: true,
  jwks_url: "https://mcp.example.com/.well-known/jwks.json",
  issuer: "https://mcp.example.com",
  audience: "https://orders.example.com",
  header: "X-Forge-Identity",
  ttl_secs: 120,
  claims: [],
};

describe("what the upstream receives", () => {
  it("shows a user's token with this tool's settings", () => {
    const p = JSON.parse(payloadExample(v, "shop"));
    expect(p).toMatchObject({
      iss: v.issuer,
      aud: v.audience,
      login: "ravi-acme",
      tenant: "acme",
      project: "shop",
      tool: "get_order",
    });
    expect(p.sub).toMatch(/^user\|[0-9a-f-]{36}$/);
    expect(p.exp - p.iat).toBe(120);
    // Only sent when known, and only on test tokens.
    expect(p).not.toHaveProperty("email");
    expect(p).not.toHaveProperty("sample");
  });

  it("covers everyone a call can be for", () => {
    expect(PAYLOAD_PEOPLE.map((p) => p.sub)).toEqual([
      "user|<user id>",
      "local|<tenant id>:<member id>",
      "<their id at the provider>",
      "embed|<the subject you sent>",
    ]);
    expect(PAYLOAD_PEOPLE.filter((p) => p.login).map((p) => p.sub)).toEqual(["user|<user id>"]);
  });
});
