import { describe, expect, it } from "vitest";

import { canRestore, serverStatus, toolWait } from "./secrets";

describe("secret restore", () => {
  const now = new Date("2026-12-05T12:00:00Z");
  it("offers restore only while a previous version is kept", () => {
    expect(canRestore("2026-12-06T00:00:00Z", now)).toBe(true);
    expect(canRestore("2026-12-05T11:59:59Z", now)).toBe(false);
    expect(canRestore(null, now)).toBe(false);
    expect(canRestore(undefined, now)).toBe(false);
    expect(canRestore("not a date", now)).toBe(false);
  });
});

describe("a tool waiting on a secret", () => {
  it("says the provider is awaited, not that the tenant must act", () => {
    expect(toolWait({ needs_setup: true, waiting_on_provider: true })).toBe("Waiting on your provider");
    expect(toolWait({ needs_setup: true, waiting_on_provider: false })).toBe("Needs a secret");
    expect(toolWait({ needs_setup: false, waiting_on_provider: false })).toBeNull();
  });
});

describe("a server's status", () => {
  it("asks for setup only when the tenant has a secret to set", () => {
    expect(serverStatus({ needs_setup: 0, missing_secrets: [] })).toBe("ready");
    expect(serverStatus({ needs_setup: 2, missing_secrets: ["A"] })).toBe("setup");
    expect(serverStatus({ needs_setup: 2, missing_secrets: [] })).toBe("provider");
  });
});
