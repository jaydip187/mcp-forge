import { describe, expect, it } from "vitest";

import { ConsoleError } from "@/console/client";
import { DEFAULT_EXPIRY, expiryFrom, isExpired, saveProblems, tokenErrors } from "./tokenForm";

const now = new Date("2026-12-22T12:00:00Z");

describe("operator token form", () => {
  it("expires in 90 days unless told otherwise", () => {
    expect(DEFAULT_EXPIRY).toBe("90");
    expect(expiryFrom(DEFAULT_EXPIRY, "", now)).toBe("2027-03-22T12:00:00.000Z");
    expect(expiryFrom("never", "", now)).toBeNull();
    expect(expiryFrom("custom", "2027-01-05T10:00:00Z", now)).toBe("2027-01-05T10:00:00.000Z");
  });

  it("names the field with the problem", () => {
    expect(tokenErrors("billing-sync", ["tenants:read"], "90", "", now)).toEqual({});
    expect(Object.keys(tokenErrors("", ["tenants:read"], "90", "", now))).toEqual(["name"]);
    expect(Object.keys(tokenErrors("billing sync", ["tenants:read"], "90", "", now))).toEqual(["name"]);
    expect(Object.keys(tokenErrors("a", [], "90", "", now))).toEqual(["scopes"]);
    expect(Object.keys(tokenErrors("a", ["x"], "custom", "2026-12-01T00:00", now))).toEqual(["expires_at"]);
    expect(Object.keys(tokenErrors("a", ["x"], "custom", "", now))).toEqual(["expires_at"]);
  });

  it("marks expired tokens", () => {
    expect(isExpired({ expires_at: "2026-12-22T11:59:59Z" }, now)).toBe(true);
    expect(isExpired({ expires_at: "2026-12-23T00:00:00Z" }, now)).toBe(false);
    expect(isExpired({ expires_at: null }, now)).toBe(false);
  });

  it("puts a refused save by its field", () => {
    expect(saveProblems(new ConsoleError(409, "conflict", "a token named `x` already exists"))).toEqual({ name: "a token named `x` already exists" });
    expect(saveProblems(new ConsoleError(422, "validation", "bad", [{ field: "scopes[0]", message: "unknown scope" }]))).toEqual({ scopes: "unknown scope" });
    expect(saveProblems(new Error("offline"))).toEqual({ general: "offline" });
  });
});
