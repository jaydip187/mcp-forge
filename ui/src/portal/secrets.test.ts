import { describe, expect, it } from "vitest";

import { canRestore } from "./secrets";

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
