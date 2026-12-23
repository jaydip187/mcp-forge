import { describe, expect, it } from "vitest";

import { fullUsername, slugWarning } from "./username";

describe("tenant usernames", () => {
  it("end with the tenant", () => {
    expect(fullUsername(" ravi ", "acme")).toBe("ravi-acme");
    expect(fullUsername("ann@acme.com", "acme")).toBe("ann@acme.com-acme");
  });

  it("aren't doubled when typed in full", () => {
    expect(fullUsername("ravi-acme", "acme")).toBe("ravi-acme");
    expect(fullUsername("Ravi-ACME", "acme")).toBe("Ravi-acme");
  });

  it("stay empty until a name is typed", () => {
    expect(fullUsername("  ", "acme")).toBe("");
    expect(fullUsername("-acme", "acme")).toBe("");
    expect(fullUsername("ravi", "")).toBe("");
  });

  it("are the slug warning's example", () => {
    expect(slugWarning("globex")).toContain("ravi-globex");
    expect(slugWarning("")).toContain("ravi-acme");
    expect(slugWarning("globex")).toMatch(/can't change this later/);
  });
});
