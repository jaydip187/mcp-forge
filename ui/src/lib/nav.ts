import { hashParts, href, parseRoute, type Route } from "./router";

/**
 * What the app shows where. Self-hosted: projects, Approvals, Users (admins).
 * Operator mode (the hosted console): Tenants, Templates, Approvals, Branding, Audit, and inside a
 * tenant (`#/t/{slug}/...`) its projects in the normal builder. Pages and
 * controls the hosted builder API refuses are not shown in operator mode.
 */

/** The Settings page's tabs, in order. */
export const SETTINGS_TABS = [
  { tab: "overview", label: "Overview" },
  { tab: "tokens", label: "API tokens" },
  { tab: "tenant-apis", label: "Tenant APIs" },
  { tab: "project-apis", label: "Project APIs" },
  { tab: "mcp-servers", label: "MCP servers" },
] as const;

export type SettingsTab = (typeof SETTINGS_TABS)[number]["tab"];

/** The console's own pages (operator mode, no tenant open). */
export type ConsoleRoute =
  | { page: "tenants" }
  | { page: "tenant"; slug: string }
  | { page: "templates" }
  | { page: "template"; slug: string }
  | { page: "branding" }
  | { page: "audit" }
  | { page: "approvals" }
  /** `op` opens one endpoint on the API tabs. */
  | { page: "settings"; tab: SettingsTab; op?: string }
  | { page: "notFound" }
  | { page: "unavailable" };

export function parseConsoleHash(hash: string): ConsoleRoute {
  const parts = hashParts(hash);
  if (parts?.[0] === "settings") return parseSettings(parts.slice(1));
  if (!parts || parts.length > 2) return { page: "notFound" };
  const [a, b] = parts;
  if (a === "tenants") return b ? { page: "tenant", slug: b } : { page: "tenants" };
  if (a === "templates") return b ? { page: "template", slug: b } : { page: "templates" };
  if (a === "branding" && !b) return { page: "branding" };
  if (a === "audit" && !b) return { page: "audit" };
  if (a === "approvals" && !b) return { page: "approvals" };
  return { page: "notFound" };
}

function parseSettings([name = "overview", op, ...rest]: string[]): ConsoleRoute {
  const tab = SETTINGS_TABS.find((t) => t.tab === name)?.tab;
  if (!tab || rest.length > 0) return { page: "notFound" };
  if (op === undefined) return { page: "settings", tab };
  return tab === "tenant-apis" || tab === "project-apis" ? { page: "settings", tab, op } : { page: "notFound" };
}

/** Operator mode: a console page, or the builder for one tenant. */
export type OperatorRoute = { area: "console"; route: ConsoleRoute } | { area: "tenant"; tenant: string; route: Route };

export function parseOperatorRoute(hash: string, home?: string | null, scopes?: string[]): OperatorRoute {
  const r = parseRoute(hash);
  if (r.tenant) return { area: "tenant", tenant: r.tenant, route: r };
  if (r.name === "home") {
    const first = operatorNav(home, scopes)[0];
    if (!first) return { area: "console", route: { page: "unavailable" } };
    if (first.id === "my-projects" && home) return { area: "tenant", tenant: home, route: { ...r, tenant: home } };
    return { area: "console", route: parseConsoleHash(first.href) };
  }
  return { area: "console", route: parseConsoleHash(hash) };
}

/** Links to the console pages. */
export const consoleHref = {
  tenants: () => "#/tenants",
  tenant: (slug: string) => `#/tenants/${encodeURIComponent(slug)}`,
  templates: () => "#/templates",
  branding: () => "#/branding",
  audit: () => "#/audit",
  approvals: () => "#/approvals",
  settings: (tab: SettingsTab = "overview", op?: string) =>
    `#/settings${tab === "overview" ? "" : `/${tab}`}${op ? `/${encodeURIComponent(op)}` : ""}`,
  /** A tenant's projects in the builder. */
  builder: (slug: string) => `#/t/${encodeURIComponent(slug)}/`,
};

export type NavId = "projects" | "approvals" | "users" | "upgrade" | "my-projects" | "tenants" | "templates" | "branding" | "audit" | "settings";

export interface NavItem {
  id: NavId;
  label: string;
  href: string;
  group?: "Projects" | "Administration";
}

/** Whether this account answers calls waiting in My projects. */
export function answersApprovals(home?: string | null, scopes?: string[]): home is string {
  return !!home && (scopes === undefined || scopes.includes("projects:write"));
}

/** Whether this account may change the install's own name and look. */
export function canBrand(scopes?: string[]): boolean {
  return scopes === undefined || scopes.includes("branding:write");
}

/** Use the sidebar order and read permissions for the initial landing page too. */
function operatorNav(home?: string | null, scopes?: string[]): NavItem[] {
  const can = (scope: string) => scopes === undefined || scopes.includes(scope);
  const items: NavItem[] = [];
  if (home && can("tenants:read"))
    items.push({ group: "Projects", id: "my-projects", label: "All projects", href: consoleHref.builder(home) });
  if (can("templates:read"))
    items.push({ group: "Projects", id: "templates", label: "Templates", href: consoleHref.templates() });
  if (answersApprovals(home, scopes))
    items.push({ group: "Projects", id: "approvals", label: "Approvals", href: consoleHref.approvals() });
  if (can("tenants:read"))
    items.push({ group: "Administration", id: "tenants", label: "Tenants", href: consoleHref.tenants() });
  if (canBrand(scopes))
    items.push({ group: "Administration", id: "branding", label: "Branding", href: consoleHref.branding() });
  if (can("audit:read"))
    items.push({ group: "Administration", id: "audit", label: "Audit log", href: consoleHref.audit() });
  // Last, so it is the landing page only for an account with nothing else to open.
  items.push({ group: "Administration", id: "settings", label: "Settings", href: consoleHref.settings() });
  return items;
}

export function mainNav({ operator, isAdmin, home, scopes }: { operator: boolean; isAdmin: boolean; home?: string | null; scopes?: string[] }): NavItem[] {
  if (operator) return operatorNav(home, scopes);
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
  /** Calls waiting for a person, inside the builder. Hosted has a page per tenant (its portal) and one for My projects. */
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
