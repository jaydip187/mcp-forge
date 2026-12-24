import { describe, expect, it } from "vitest";

import { needsUserCheck, testResult, type ProjectCheck } from "./userCheck";

const check = (url: string | null, shared_with: number): ProjectCheck => ({ url, shared_with, project: "orders" });

describe("a project's user check", () => {
  it("warns while tenants have the project and it has no address", () => {
    expect(needsUserCheck(check(null, 1))).toBe(true);
    expect(needsUserCheck(check(null, 0))).toBe(false);
    expect(needsUserCheck(check("https://crm.example.com/users", 3))).toBe(false);
    // Not loaded, or not the operator's own project.
    expect(needsUserCheck(null)).toBe(false);
  });

  it("says what a test found", () => {
    expect(testResult("ana@x.io", "acme", { exists: true })).toEqual({ ok: true, text: "ana@x.io exists for acme." });
    expect(testResult("ana@x.io", "acme", { exists: false })).toEqual({ ok: true, text: "ana@x.io doesn't exist for acme." });
    expect(testResult("ana@x.io", "acme", { exists: null, reason: "could not connect" })).toEqual({ ok: false, text: "No answer: could not connect." });
  });
});
