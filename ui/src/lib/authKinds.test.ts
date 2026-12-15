import { describe, expect, it } from "vitest";

import { headerChoice, identityDefaults, identityErrors, secretSent } from "@/lib/authKinds";
import { describeAuth } from "@/pages/AuthTab";

describe("identity assertion kind", () => {
  it("starts with the server's defaults", () => {
    expect(identityDefaults()).toEqual({ type: "identity_assertion", audience: "", header: "X-Forge-Identity", ttl_secs: 60 });
  });

  it("maps a header to its choice, keeping custom names custom", () => {
    expect(headerChoice("authorization")).toBe("Authorization");
    expect(headerChoice("x-forge-identity")).toBe("X-Forge-Identity");
    expect(headerChoice("X-User-Token")).toBe("custom");
  });

  it("checks audience, header and lifetime like the server", () => {
    const ok = { ...identityDefaults(), audience: "api" };
    expect(identityErrors({ ...identityDefaults(), audience: " " }).audience).toBeTruthy();
    expect(identityErrors({ ...ok, audience: "a".repeat(513) }).audience).toBeTruthy();
    expect(identityErrors({ ...ok, ttl_secs: 29 }).ttl_secs).toBeTruthy();
    expect(identityErrors({ ...ok, ttl_secs: 301 }).ttl_secs).toBeTruthy();
    expect(identityErrors({ ...ok, ttl_secs: 60.5 }).ttl_secs).toBeTruthy();
    expect(identityErrors({ ...ok, header: "bad header" }).header).toBeTruthy();
    expect(identityErrors({ ...ok, header: "" }).header).toBeTruthy();
    expect(identityErrors({ ...ok, ttl_secs: 300 })).toEqual({});
    expect(identityErrors({ ...ok, ttl_secs: 30, header: "X-User-Token" })).toEqual({});
  });

  it("sends the secret unless the token goes in Authorization", () => {
    expect(secretSent("AUTHORIZATION")).toBe(false);
    expect(secretSent("X-Forge-Identity")).toBe(true);
  });

  it("describes both person kinds", () => {
    expect(describeAuth({ type: "identity_assertion", audience: "coderscout-api", header: "Authorization", ttl_secs: 60 })).toContain(
      "coderscout-api",
    );
    expect(describeAuth({ type: "oauth2_token_exchange", token_url: "https://idp.example.com/t", client_id: "c", scopes: [] })).toContain(
      "token exchange",
    );
  });
});
