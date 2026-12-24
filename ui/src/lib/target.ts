/**
 * Which builder API the app talks to: the local server's `/api`
 * (self-hosted) or one tenant's builder API
 * under the operator API. Both use same-origin cookies. Builder pages
 * never see the difference: they pass the same `/projects/...` paths.
 */
export type Target = { kind: "self" } | { kind: "operator"; tenant: string } | NoTarget;

/**
 * Operator mode with no tenant open: every builder call is refused before
 * it is sent. Operator mode never falls back to the local `/api`.
 */
export type NoTarget = { kind: "none" };

// Older dashboards kept an API token in this tab. Never read or reuse it.
try {
  globalThis.sessionStorage?.removeItem("forge-operator-token");
} catch {
  // Storage can be disabled independently of the dashboard.
}

/**
 * Sent on every dashboard call. The server rejects state-changing requests
 * without it, so other sites can't forge them with the session cookie
 * (custom headers need a CORS preflight, which the server never grants).
 */
export const CSRF_HEADER = "X-Mcp-Forge";

let current: Target = { kind: "self" };
/** In-flight calls must also stop when the operator session ends. */
let generation = 0;

const same = (a: Target, b: Target) =>
  a.kind === b.kind && (a.kind !== "operator" || (b.kind === "operator" && a.tenant === b.tenant));

/** The target every builder API call uses from now on. Setting the same one again is a no-op. */
export function setTarget(t: Target) {
  if (same(current, t)) return;
  current = t;
  generation += 1;
}

/** Even with no tenant open, discard pending console requests at sign-out. */
export function clearOperatorTarget() {
  current = { kind: "none" };
  generation += 1;
}

export function getTarget(): Target {
  return current;
}

/** Which target change we're on: a call compares it with the one it started under. */
export function targetGeneration(): number {
  return generation;
}

/** The full URL for a builder API path such as `/projects`. */
export function apiUrl(target: Exclude<Target, NoTarget>, path: string): string {
  if (target.kind === "self") return `/api${path}`;
  return `/operator/v1/tenants/${encodeURIComponent(target.tenant)}/api${path}`;
}

/** Skip the browser warning page on tunneled operator requests. */
export const TUNNEL_HEADERS: Record<string, string> = { "ngrok-skip-browser-warning": "1" };

/** The message for a successful answer that isn't JSON: something in front of the server answered. */
export const NOT_JSON_MESSAGE =
  "The answer wasn't from this server: something in front of it (a proxy or tunnel page) answered instead.";

export function authHeaders(kind: "self" | "operator"): {
  headers: Record<string, string>;
  credentials: RequestCredentials;
} {
  return {
    headers: { ...(kind === "operator" ? TUNNEL_HEADERS : {}), [CSRF_HEADER]: "1" },
    credentials: "same-origin",
  };
}

/**
 * Operator mode only when the server marked the page (`<meta
 * name="forge-mode" content="operator">`); a typed `#/t/...` on a
 * self-hosted server changes nothing. The Vite dev server serves no marker,
 * so there (`dev`) a hash naming a tenant also counts.
 */
export function operatorModeFrom(meta: string | null | undefined, hash: string, dev: boolean): boolean {
  return meta === "operator" || (dev && /^#\/t\/[^/]/.test(hash));
}

export function isOperatorMode(): boolean {
  if (typeof document === "undefined") return false;
  const meta = document.querySelector('meta[name="forge-mode"]')?.getAttribute("content");
  return operatorModeFrom(meta, window.location.hash, import.meta.env.DEV);
}

/** The hash prefix for links: `#/t/{slug}` for a tenant, `#` self-hosted. */
export function hashPrefix(target: Target = current): string {
  return target.kind === "operator" ? `#/t/${encodeURIComponent(target.tenant)}` : "#";
}
