import { describe, expect, it } from "vitest";

import { emptyDb } from "@/pages/DatabasesTab";

import { notAReference } from "./secretRef";

describe("secret references", () => {
  it("suggests only sealed: in hosted mode", () => {
    for (const what of ["secret", "connection string"] as const) {
      expect(notAReference(what, true)).toContain("sealed:NAME");
      expect(notAReference(what, true)).not.toMatch(/env:|keyring:/);
      expect(notAReference(what, false)).toContain("env:NAME or keyring:NAME");
      expect(notAReference(what, false)).not.toContain("sealed:");
    }
  });

  it("starts a hosted database form at sealed:", () => {
    expect(emptyDb(true).dsn_ref).toBe("sealed:");
    expect(emptyDb(false).dsn_ref).toBe("env:");
  });
});
