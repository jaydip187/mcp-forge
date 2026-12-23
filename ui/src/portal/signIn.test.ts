import { describe, expect, it } from "vitest";

import { parseHash, visiblePages } from "./routes";
import { linkAction, passwordChanged, signInLabel, type SignIn } from "./signIn";

describe("a user's sign-in", () => {
  it("is named and offers the matching link", () => {
    const cases: [SignIn, string, string][] = [
      ["none", "No sign-in", "Send set-password link"],
      ["invited", "Link sent", "Send set-password link"],
      ["active", "Can sign in", "Send reset link"],
    ];
    for (const [s, label, action] of cases) {
      expect(signInLabel(s)).toBe(label);
      expect(linkAction(s)).toBe(action);
    }
  });
});

describe("My keys", () => {
  it("shows only when the server lists it", () => {
    expect(visiblePages(["overview", "my-keys"]).map((p) => p.label)).toEqual(["Overview", "My keys"]);
    expect(visiblePages(["overview", "keys"]).map((p) => p.label)).toEqual(["Overview", "Access keys"]);
    expect(parseHash("#/my-keys")).toEqual({ page: "my-keys" });
  });
});

describe("the password changed message", () => {
  it("shows once and leaves the address clean", () => {
    const first = passwordChanged("/t/acme/", "?password=changed", "#/servers/crm");
    expect(first).toEqual({ changed: true, address: "/t/acme/#/servers/crm" });
    expect(passwordChanged("/t/acme/", "", "#/servers/crm").changed).toBe(false);
  });

  it("keeps the rest of the address", () => {
    expect(passwordChanged("/", "?a=1&password=changed", "")).toEqual({ changed: true, address: "/?a=1" });
    expect(passwordChanged("/", "?password=other", "").changed).toBe(false);
  });
});
