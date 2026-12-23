import { describe, expect, it } from "vitest";

import { answersApprovals, canBrand, consoleHref, features, mainNav, noProjectsHint, pageAvailable, parseConsoleHash, parseOperatorRoute, SETTINGS_TABS } from "./nav";
import { parseRoute } from "./router";

describe("compact workspace", () => {
  it("groups home projects and templates before administration", () => {
    const nav = mainNav({ operator: true, isAdmin: true, home: "home" });
    expect(nav.map((n) => n.label)).toEqual(["All projects", "Templates", "Approvals", "Tenants", "Branding", "Audit log", "Settings"]);
    expect(nav.map((n) => n.group)).toEqual(["Projects", "Projects", "Projects", "Administration", "Administration", "Administration", "Administration"]);
    expect(nav[0]?.href).toBe("#/t/home/");
    expect(parseOperatorRoute("", "home")).toEqual({ area: "tenant", tenant: "home", route: { name: "home", tenant: "home" } });
    expect(parseOperatorRoute("#/?new", "home")).toMatchObject({ area: "tenant", tenant: "home" });
  });

  it("opens the first permitted page when the home builder is unavailable", () => {
    const operator = { operator: true, isAdmin: false, home: "home" };
    expect(mainNav({ ...operator, scopes: ["templates:read", "audit:read"] }).map((n) => n.id)).toEqual(["templates", "audit", "settings"]);
    expect(mainNav({ ...operator, scopes: ["tenants:read"] }).map((n) => n.label)).toEqual(["All projects", "Tenants", "Settings"]);
    expect(parseOperatorRoute("", null, ["tenants:read", "templates:read"])).toMatchObject({ route: { page: "templates" } });
    expect(parseOperatorRoute("#/", null, ["tenants:read"])).toMatchObject({ route: { page: "tenants" } });
    expect(parseOperatorRoute("", "home", ["audit:read"])).toMatchObject({ route: { page: "audit" } });
    expect(parseOperatorRoute("", "home", [])).toMatchObject({ route: { page: "settings", tab: "overview" } });
    expect(parseOperatorRoute("", "home", ["tokens:write"])).toMatchObject({ route: { page: "settings" } });
  });

  it.each(["#/tenants/a/b", "#/templates/a/b", "#/audit/extra", "#/tenants//a", "#/templates/%E0%A4%A", "#/t/%", "#/unknown"])(
    "rejects %s instead of opening the default page",
    (hash) => expect(parseOperatorRoute(hash, "home")).toEqual({ area: "console", route: { page: "notFound" } }),
  );

  it("keeps explicit tenant and template bookmarks when home is available", () => {
    expect(parseOperatorRoute("#/t/acme/p/p1/auth", "home")).toMatchObject({
      area: "tenant", tenant: "acme", route: { name: "project", projectId: "p1", tab: "auth" },
    });
    expect(parseOperatorRoute("#/templates/base", "home")).toEqual({ area: "console", route: { page: "template", slug: "base" } });
    expect(parseOperatorRoute("#/tenants/acme", "home")).toEqual({ area: "console", route: { page: "tenant", slug: "acme" } });
  });
});

describe("the dashboard's Approvals page", () => {
  it("needs projects:write and a My projects tenant", () => {
    const ids = (home: string | null, scopes: string[]) => mainNav({ operator: true, isAdmin: true, home, scopes }).map((n) => n.id);
    expect(ids("home", ["projects:write"])).toContain("approvals");
    expect(ids(null, ["projects:write"])).not.toContain("approvals");
    expect(ids("home", ["projects:read", "tenants:read"])).not.toContain("approvals");
    expect(answersApprovals("home", ["projects:write"])).toBe(true);
    expect(answersApprovals(null, ["projects:write"])).toBe(false);
  });

  it("opens at #/approvals, outside any tenant", () => {
    expect(consoleHref.approvals()).toBe("#/approvals");
    expect(parseOperatorRoute("#/approvals", "home")).toEqual({ area: "console", route: { page: "approvals" } });
    expect(parseConsoleHash("#/approvals/x")).toEqual({ page: "notFound" });
  });
});

describe("the Branding page", () => {
  it("is in the sidebar only with its permission", () => {
    const ids = (scopes: string[]) => mainNav({ operator: true, isAdmin: true, scopes }).map((n) => n.id);
    expect(ids(["tenants:read", "branding:write", "audit:read"])).toEqual(["tenants", "branding", "audit", "settings"]);
    expect(ids(["tenants:read", "tenants:write", "audit:read"])).not.toContain("branding");
  });

  it("opens at #/branding, and not without the permission", () => {
    expect(consoleHref.branding()).toBe("#/branding");
    expect(parseOperatorRoute("#/branding", "home", ["branding:write"])).toEqual({ area: "console", route: { page: "branding" } });
    expect(parseOperatorRoute("", null, ["branding:write"])).toEqual({ area: "console", route: { page: "branding" } });
    expect(parseConsoleHash("#/branding/x")).toEqual({ page: "notFound" });
    expect(canBrand(["branding:write"])).toBe(true);
    expect(canBrand(["tenants:write"])).toBe(false);
  });
});

describe("nav model", () => {
  it("operator_mode_hides_self_hosted_pages", () => {
    // Operator mode without My projects: the console pages, never Users or Approvals.
    expect(mainNav({ operator: true, isAdmin: true }).map((n) => n.id)).toEqual(["templates", "tenants", "branding", "audit", "settings"]);
    expect(mainNav({ operator: true, isAdmin: false }).map((n) => n.id)).toEqual(["templates", "tenants", "branding", "audit", "settings"]);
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
    expect(parseOperatorRoute("")).toEqual({ area: "console", route: { page: "templates" } });
    expect(parseOperatorRoute("#/tenants/acme")).toEqual({ area: "console", route: { page: "tenant", slug: "acme" } });
    expect(parseOperatorRoute("#/templates")).toEqual({ area: "console", route: { page: "templates" } });
    expect(parseOperatorRoute("#/templates/base")).toEqual({ area: "console", route: { page: "template", slug: "base" } });
    expect(parseOperatorRoute("#/audit")).toEqual({ area: "console", route: { page: "audit" } });
    expect(parseOperatorRoute("#/t/acme/p/p1/tools")).toEqual({
      area: "tenant",
      tenant: "acme",
      route: { name: "project", projectId: "p1", tab: "tools", tenant: "acme" },
    });
    expect(parseConsoleHash("#/nonsense")).toEqual({ page: "notFound" });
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

describe("settings routes", () => {
  it("round-trips every tab", () => {
    expect(parseConsoleHash("#/settings")).toEqual({ page: "settings", tab: "overview" });
    expect(consoleHref.settings()).toBe("#/settings");
    for (const { tab } of SETTINGS_TABS) expect(parseConsoleHash(consoleHref.settings(tab)), tab).toEqual({ page: "settings", tab });
  });

  it("links to one endpoint on the API tabs only", () => {
    expect(consoleHref.settings("tenant-apis", "create-tenant")).toBe("#/settings/tenant-apis/create-tenant");
    expect(parseConsoleHash("#/settings/project-apis/list-tools")).toEqual({ page: "settings", tab: "project-apis", op: "list-tools" });
    for (const h of ["#/settings/tokens/x", "#/settings/nope", "#/settings/tenant-apis/a/b"]) expect(parseConsoleHash(h), h).toEqual({ page: "notFound" });
  });
});
