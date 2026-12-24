import { describe, expect, it } from "vitest";

import { emailError } from "./email";

describe("email", () => {
  it("is required and looks like an address", () => {
    for (const bad of ["", "   ", "ana", "@x.io", "a@b", "a@.io", "a@x.", "a b@x.io", "a@@x.io", `${"a".repeat(250)}@x.io`])
      expect(emailError(bad), bad).toBeTruthy();
    for (const ok of ["ana@acme.example", "  ana@acme.example ", "Ana+1@Acme.co.in"]) expect(emailError(ok), ok).toBeUndefined();
  });
});
