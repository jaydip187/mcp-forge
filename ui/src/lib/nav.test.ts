import { describe, expect, it } from "vitest";

import { features, mainNav, noProjectsHint, pageAvailable, parseConsoleHash, parseOperatorRoute } from "./nav";
import { parseRoute } from "./router";

describe("nav model", () => {
  it("operator nav puts My projects first when home is set", () => {
    const nav = mainNav({ operator: true, isAdmin: true, home: "my-projects" });
    expect(nav[0]).toEqual({ id: "my-projects", label: "My projects", href: "#/t/my-projects/" });
    expect(nav.map((n) => n.id)).toEqual(["my-projects", "tenants", "templates", "audit"]);
  });

  it("no My projects without home", () => {
    expect(mainNav({ operator: true, isAdmin: true }).map((n) => n.id)).toEqual(["tenants", "templates", "audit"]);
    // Self-hosted never shows it.
    expect(mainNav({ operator: false, isAdmin: true, home: "x" }).map((n) => n.id)).not.toContain("my-projects");
  });

  it("operator_mode_hides_self_hosted_pages", () => {
    // Operator mode: the console pages, never Users or Approvals.
    expect(mainNav({ operator: true, isAdmin: true }).map((n) => n.id)).toEqual(["tenants", "templates", "audit"]);
    expect(mainNav({ operator: true, isAdmin: false }).map((n) => n.id)).toEqual(["tenants", "templates", "audit"]);
    // Self-hosted is as before.
    expect(mainNav({ operator: false, isAdmin: true }).map((n) => n.id)).toEqual(["projects", "approvals", "users", "upgrade"]);
    expect(mainNav({ operator: false, isAdmin: false }).map((n) => n.id)).toEqual(["projects", "approvals"]);

    // Typing the hash by hand doesn't reach the hidden pages either.
    for (const h of ["#/t/acme/users", "#/t/acme/approvals", "#/t/acme/oauth/consent/r1", "#/t/acme/upgrade"]) {
      expect(pageAvailable(parseRoute(h), true), h).toBe(false);
    }
    for (const h of ["#/t/acme/", "#/t/acme/p/p1/tools", "#/t/acme/p/p1/connect", "#/t/acme/p/p1/import", "#/t/acme/p/p1/tools/t1"]) {
      expect(pageAvailable(parseRoute(h), true), h).toBe(true);
    }
    for (const h of ["#/users", "#/approvals", "#/oauth/consent/r1", "#/p/p1/tools", "#/upgrade"]) {
      expect(pageAvailable(parseRoute(h), false), h).toBe(true);
    }

    expect(features(true)).toEqual({
      approvals: false,
      users: false,
      connectAsPerson: false,
      improveWithClaude: false,
      slugChange: false,
    });
    expect(Object.values(features(false)).every(Boolean)).toBe(true);
  });

  it("operator_routes_split_console_and_tenant", () => {
    expect(parseOperatorRoute("")).toEqual({ area: "console", route: { page: "tenants" } });
    expect(parseOperatorRoute("#/tenants/acme")).toEqual({ area: "console", route: { page: "tenant", slug: "acme" } });
    expect(parseOperatorRoute("#/templates")).toEqual({ area: "console", route: { page: "templates" } });
    expect(parseOperatorRoute("#/templates/base")).toEqual({ area: "console", route: { page: "template", slug: "base" } });
    expect(parseOperatorRoute("#/audit")).toEqual({ area: "console", route: { page: "audit" } });
    expect(parseOperatorRoute("#/t/acme/p/p1/tools")).toEqual({
      area: "tenant",
      tenant: "acme",
      route: { name: "project", projectId: "p1", tab: "tools", tenant: "acme" },
    });
    expect(parseConsoleHash("#/nonsense")).toEqual({ page: "tenants" });
  });
});

describe("no projects hint", () => {
  it("points admins at the + button", () => {
    expect(noProjectsHint(true)).toBe("No projects yet. Use + to create one.");
  });
  it("tells members an admin shares projects, since they have no + button", () => {
    expect(noProjectsHint(false)).toBe("No projects shared with you yet. An admin can give you access.");
  });
});
