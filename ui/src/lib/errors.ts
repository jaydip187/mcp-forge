import { ApiError } from "@/api";

/** The full-page states the app can show instead of a page. */
export type StateKind = "notFound" | "forbidden" | "server" | "offline" | "unauthorized" | "unavailable" | "crashed";

/** Which full-page state an error needs; `null` means show its message inline (a form error, a 422). */
export function errorKind(e: unknown): StateKind | null {
  if (!(e instanceof ApiError)) return null;
  if (e.status === 0) return "offline";
  if (e.status === 401) return "unauthorized";
  if (e.status === 403) return "forbidden";
  if (e.status === 404) return "notFound";
  if (e.status >= 500) return "server";
  return null;
}

/** One line to paste into a bug report: request, status and code, the reference in the server's log, time. */
export function errorDetails(e: unknown, method?: string, path?: string): string {
  const what =
    e instanceof ApiError ? `${e.status} ${e.code}` : e instanceof Error ? e.message : String(e);
  const req = method && path ? `${method} ${path} · ` : "";
  const ref = e instanceof ApiError && e.reference ? ` · Reference ${e.reference}` : "";
  return `${req}${what}${ref} · ${new Date().toISOString()}`;
}

/**
 * The state for a page whose main load failed. A 400 there means the id in
 * the link isn't one the server can read, which is a page that doesn't exist.
 */
export function loadFailureKind(e: unknown): StateKind {
  if (e instanceof ApiError && e.status === 400) return "notFound";
  return errorKind(e) ?? "server";
}
