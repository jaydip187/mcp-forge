import type { ComponentType } from "react";
import { ActivityIcon, AppWindowIcon, BadgeCheckIcon, CableIcon, GlobeIcon, HomeIcon, PaletteIcon, KeyRoundIcon, KeySquareIcon, LockIcon, PlugIcon, ServerIcon, ShieldCheckIcon, SlidersHorizontalIcon, UserRoundCheckIcon, UserRoundIcon, UsersIcon } from "lucide-react";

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
  | { page: "my-keys" }
  | { page: "users" }
  | { page: "access" }
  | { page: "connect" }
  | { page: "verify" }
  | { page: "apps" }
  | { page: "calls" }
  | { page: "approvals" }
  | { page: "user-check" };

const SIMPLE = ["overview", "servers", "connections", "secrets", "members", "keys", "my-keys", "apps", "calls", "domains", "branding", "users", "access", "connect", "verify", "approvals", "user-check"] as const;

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
  { id: "approvals", label: "Approvals", icon: BadgeCheckIcon },
  { id: "connections", label: "Connections", icon: PlugIcon },
  { id: "secrets", label: "Secrets", icon: LockIcon },
  { id: "members", label: "Members", icon: UsersIcon },
  { id: "users", label: "Users", icon: UserRoundIcon },
  { id: "user-check", label: "User check", icon: UserRoundCheckIcon },
  { id: "keys", label: "Access keys", icon: KeyRoundIcon },
  { id: "my-keys", label: "My keys", icon: KeySquareIcon },
  { id: "access", label: "Access", icon: SlidersHorizontalIcon },
  { id: "connect", label: "Connect", icon: CableIcon },
  { id: "verify", label: "Verify", icon: ShieldCheckIcon },
  { id: "apps", label: "Connected apps", icon: AppWindowIcon },
  { id: "calls", label: "Calls", icon: ActivityIcon },
  { id: "domains", label: "Domains", icon: GlobeIcon },
  { id: "branding", label: "Branding", icon: PaletteIcon },
];

/** The sidebar for someone whose session allows `pages` (the server decides). */
export function visiblePages(pages: string[]): NavItem[] {
  return NAV.filter((n) => pages.includes(n.id));
}
