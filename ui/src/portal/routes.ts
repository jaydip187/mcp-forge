import type { ComponentType } from "react";
import { ActivityIcon, AppWindowIcon, GlobeIcon, HomeIcon, PaletteIcon, KeyRoundIcon, LockIcon, PlugIcon, ServerIcon, UsersIcon } from "lucide-react";

export type Route =
  | { page: "overview" }
  | { page: "servers" }
  | { page: "server"; slug: string }
  | { page: "connections" }
  | { page: "domains" }
  | { page: "branding" }
  | { page: "secrets" }
  | { page: "members" }
  | { page: "keys" }
  | { page: "apps" }
  | { page: "calls" };

const SIMPLE = ["overview", "servers", "connections", "secrets", "members", "keys", "apps", "calls", "domains", "branding"] as const;

/** `#/servers/crm` → the server page for `crm`; anything unknown → the overview. */
export function parseHash(hash: string): Route {
  const parts = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (parts[0] === "servers" && parts[1]) return { page: "server", slug: parts[1] };
  const p = parts[0] as (typeof SIMPLE)[number];
  return SIMPLE.includes(p) ? ({ page: p } as Route) : { page: "overview" };
}

export function href(route: Route): string {
  return route.page === "server" ? `#/servers/${encodeURIComponent(route.slug)}` : `#/${route.page}`;
}

export interface NavItem {
  id: string;
  label: string;
  icon: ComponentType<{ className?: string }>;
}

const NAV: NavItem[] = [
  { id: "overview", label: "Overview", icon: HomeIcon },
  { id: "servers", label: "MCP servers", icon: ServerIcon },
  { id: "connections", label: "Connections", icon: PlugIcon },
  { id: "secrets", label: "Secrets", icon: LockIcon },
  { id: "members", label: "Members", icon: UsersIcon },
  { id: "keys", label: "Access keys", icon: KeyRoundIcon },
  { id: "apps", label: "Connected apps", icon: AppWindowIcon },
  { id: "calls", label: "Calls", icon: ActivityIcon },
  { id: "domains", label: "Domains", icon: GlobeIcon },
  { id: "branding", label: "Branding", icon: PaletteIcon },
];

/** The sidebar for someone whose session allows `pages` (the server decides). */
export function visiblePages(pages: string[]): NavItem[] {
  return NAV.filter((n) => pages.includes(n.id));
}
