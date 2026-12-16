import { href, parseRoute, type Route } from "./router";

/**
 * What the app shows where. Self-hosted: projects, Approvals, Users (admins).
 * Operator mode (the hosted console): Tenants, Templates, Audit, and inside a
 * tenant (`#/t/{slug}/...`) its projects in the normal builder. Pages and
 * controls the hosted builder API refuses are not shown in operator mode.
 */

/** The console's own pages (operator mode, no tenant open). */
export type ConsoleRoute =
  | { page: "tenants" }
  | { page: "tenant"; slug: string }
  | { page: "templates" }
  | { page: "template"; slug: string }
  | { page: "audit" };

export function parseConsoleHash(hash: string): ConsoleRoute {
  const [a, b] = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (a === "tenants" && b) return { page: "tenant", slug: b };
  if (a === "templates" && b) return { page: "template", slug: b };
  if (a === "templates") return { page: "templates" };
  if (a === "audit") return { page: "audit" };
  return { page: "tenants" };
}

/** Operator mode: a console page, or the builder for one tenant. */
export type OperatorRoute = { area: "console"; route: ConsoleRoute } | { area: "tenant"; tenant: string; route: Route };

export function parseOperatorRoute(hash: string): OperatorRoute {
  const r = parseRoute(hash);
  if (r.tenant) return { area: "tenant", tenant: r.tenant, route: r };
  return { area: "console", route: parseConsoleHash(hash) };
}

/** Links to the console pages. */
export const consoleHref = {
  tenants: () => "#/tenants",
  tenant: (slug: string) => `#/tenants/${encodeURIComponent(slug)}`,
  templates: () => "#/templates",
  audit: () => "#/audit",
  /** A tenant's projects in the builder. */
  builder: (slug: string) => `#/t/${encodeURIComponent(slug)}/`,
};

export type NavId = "projects" | "approvals" | "users" | "upgrade" | "my-projects" | "tenants" | "templates" | "audit";

export interface NavItem {
  id: NavId;
  label: string;
  href: string;
}

/**
 * The sidebar's top links. `home` is the operator's built-in tenant (from
 * `whoami.home_tenant`): its projects open first as My projects.
 */
export function mainNav({ operator, isAdmin, home }: { operator: boolean; isAdmin: boolean; home?: string | null }): NavItem[] {
  if (operator)
    return [
      ...(home ? [{ id: "my-projects" as const, label: "My projects", href: consoleHref.builder(home) }] : []),
      { id: "tenants", label: "Tenants", href: consoleHref.tenants() },
      { id: "templates", label: "Templates", href: consoleHref.templates() },
      { id: "audit", label: "Audit log", href: consoleHref.audit() },
    ];
  const items: NavItem[] = [
    { id: "projects", label: "All projects", href: href.home() },
    { id: "approvals", label: "Approvals", href: href.approvals() },
  ];
  if (isAdmin)
    items.push(
      { id: "users", label: "Users", href: href.users() },
      { id: "upgrade", label: "Upgrade to hosted", href: href.upgrade() },
    );
  return items;
}

/** Which self-hosted-only features are on. All of them are, self-hosted. */
export interface Features {
  /** Calls waiting for a person (the Approvals page, its poll and settings). */
  approvals: boolean;
  /** The Users page and a project's People card. */
  users: boolean;
  /** Access keys, connected apps and upstream OAuth sign-in as a person. */
  connectAsPerson: boolean;
  improveWithClaude: boolean;
  /** A project's slug is its live MCP URL in hosted mode. */
  slugChange: boolean;
}

export function features(operator: boolean): Features {
  const on = !operator;
  return { approvals: on, users: on, connectAsPerson: on, improveWithClaude: on, slugChange: on };
}

/** Whether a builder route has a page here (hidden pages also refuse a typed hash). */
export function pageAvailable(route: Route, operator: boolean): boolean {
  const f = features(operator);
  switch (route.name) {
    case "users":
    case "upgrade":
      return f.users;
    case "approvals":
      return f.approvals;
    case "consent":
      return f.connectAsPerson;
    default:
      return true;
  }
}

/** The sidebar's line when the project list is empty: only admins have a + button. */
export function noProjectsHint(isAdmin: boolean): string {
  return isAdmin ? "No projects yet. Use + to create one." : "No projects shared with you yet. An admin can give you access.";
}
