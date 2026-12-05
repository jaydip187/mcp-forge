import type { Session } from "./types";

/** Whether this person may create servers and import bundles. */
export function canBuild(s: Pick<Session, "role" | "self_service">): boolean {
  return s.role === "admin" && !!s.self_service && (s.self_service.http_tools || s.self_service.db_connections);
}
