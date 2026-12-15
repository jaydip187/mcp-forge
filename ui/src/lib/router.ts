import { useEffect, useState } from "react";

import { hashPrefix } from "./target";

/**
 * Hash routes, so the server never needs an SPA fallback. In operator mode
 * they carry the tenant: `#/t/{slug}/p/{id}/tools`.
 */
export type Route = Page & { tenant?: string };

type Page =
  | { name: "home" }
  | { name: "notFound" }
  | { name: "approvals" }
  | { name: "consent"; requestId: string }
  | { name: "users" }
  | { name: "upgrade" }
  | { name: "project"; projectId: string; tab: ProjectTab }
  | { name: "tool"; projectId: string; toolId: string | null; kind: ToolEditorKind }
  | { name: "import"; projectId: string }
  | { name: "reimport"; projectId: string; specId: string };

export type ToolEditorKind = "http" | "sql" | "graphql" | "nosql" | "chain";

export type ProjectTab = "tools" | "specs" | "auth" | "databases" | "context" | "quality" | "calls" | "audit" | "connect" | "settings";
const TABS: ProjectTab[] = ["tools", "specs", "auth", "databases", "context", "quality", "calls", "audit", "connect", "settings"];

export function parseRoute(hash: string): Route {
  // `#/?new` (the sidebar's New project link) carries a query after the path.
  const parts = hash.replace(/^#\/?/, "").split("?")[0]!.split("/").filter(Boolean).map(decodeURIComponent);
  if (parts[0] === "t" && parts[1]) {
    const tenant = parts[1];
    return { ...parsePage(parts.slice(2)), tenant };
  }
  return parsePage(parts);
}

function parsePage(parts: string[]): Page {
  const [a, pid, b, tid, c] = parts;
  if (parts.length === 0) return { name: "home" };
  if (parts.length === 1 && a === "approvals") return { name: "approvals" };
  if (parts.length === 1 && a === "users") return { name: "users" };
  if (parts.length === 1 && a === "upgrade") return { name: "upgrade" };
  if (a === "oauth" && pid === "consent" && b) return { name: "consent", requestId: b };
  if (a === "p" && pid) {
    if (b === "tools" && tid) {
      if (tid === "new") return { name: "tool", projectId: pid, toolId: null, kind: "http" };
      if (tid === "new-sql") return { name: "tool", projectId: pid, toolId: null, kind: "sql" };
      if (tid === "new-graphql") return { name: "tool", projectId: pid, toolId: null, kind: "graphql" };
      if (tid === "new-nosql") return { name: "tool", projectId: pid, toolId: null, kind: "nosql" };
      if (tid === "new-chain") return { name: "tool", projectId: pid, toolId: null, kind: "chain" };
      return { name: "tool", projectId: pid, toolId: tid, kind: "http" };
    }
    if (b === "import") return { name: "import", projectId: pid };
    if (b === "specs" && tid && c === "reimport") return { name: "reimport", projectId: pid, specId: tid };
    const tab = (TABS as string[]).includes(b ?? "") ? (b as ProjectTab) : "tools";
    return { name: "project", projectId: pid, tab };
  }
  return { name: "notFound" };
}

/** Links within the current target (a tenant's routes in operator mode). */
export const href = {
  home: () => `${hashPrefix()}/`,
  approvals: () => `${hashPrefix()}/approvals`,
  users: () => `${hashPrefix()}/users`,
  upgrade: () => `${hashPrefix()}/upgrade`,
  project: (pid: string, tab: ProjectTab = "tools") =>
    tab === "tools" ? `${hashPrefix()}/p/${encodeURIComponent(pid)}` : `${hashPrefix()}/p/${encodeURIComponent(pid)}/${tab}`,
  tool: (pid: string, tid: string | null, kind: ToolEditorKind = "http") =>
    `${hashPrefix()}/p/${encodeURIComponent(pid)}/tools/${tid ?? (kind === "http" ? "new" : `new-${kind}`)}`,
  import: (pid: string) => `${hashPrefix()}/p/${encodeURIComponent(pid)}/import`,
  reimport: (pid: string, sid: string) =>
    `${hashPrefix()}/p/${encodeURIComponent(pid)}/specs/${encodeURIComponent(sid)}/reimport`,
};

export function navigate(to: string) {
  window.location.hash = to.replace(/^#/, "");
}

export function useRoute(): Route {
  const [route, setRoute] = useState(() => parseRoute(window.location.hash));
  useEffect(() => {
    const onChange = () => setRoute(parseRoute(window.location.hash));
    window.addEventListener("hashchange", onChange);
    return () => window.removeEventListener("hashchange", onChange);
  }, []);
  return route;
}
