import { describe, expect, it } from "vitest";

import { stageLine } from "./stage";

describe("staged rollout line", () => {
  it("says who goes first until promotion", () => {
    expect(stageLine({ canaries: ["acme", "globex"], percent: 10, promoted_version: null, phase: "canary" })).toBe(
      "Staged: acme, globex and 10% of other tenants first; the rest wait for Promote",
    );
    expect(stageLine({ canaries: [], percent: 0, promoted_version: 3, phase: "everyone" })).toBe("Staged: v3 promoted to everyone");
  });
});
