/**
 * Which builder API the app talks to: the local server's `/api`
 * (self-hosted, session cookie + CSRF header) or one tenant's builder API
 * under the operator API (bearer operator token, no cookies). Builder pages
 * never see the difference: they pass the same `/projects/...` paths.
 */
export type Target = { kind: "self" } | { kind: "operator"; tenant: string } | NoTarget;

/**
 * Operator mode with no tenant open: every builder call is refused before
 * it is sent. Operator mode never falls back to the local `/api`.
 */
export type NoTarget = { kind: "none" };

/** Where the operator token lives: this tab only, gone when it closes. */
export const OPERATOR_TOKEN_KEY = "forge-operator-token";

/**
 * Sent on every self-hosted call. The server rejects state-changing requests
 * without it, so other sites can't forge them with the session cookie
 * (custom headers need a CORS preflight, which the server never grants).
 */
export const CSRF_HEADER = "X-Mcp-Forge";

type TokenStore = Pick<globalThis.Storage, "getItem">;

let current: Target = { kind: "self" };
/** Bumped whenever the target really changes, so in-flight calls can tell. */
let generation = 0;

const same = (a: Target, b: Target) =>
  a.kind === b.kind && (a.kind !== "operator" || (b.kind === "operator" && a.tenant === b.tenant));

/** The target every builder API call uses from now on. Setting the same one again is a no-op. */
export function setTarget(t: Target) {
  if (same(current, t)) return;
  current = t;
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

function defaultStore(): TokenStore | null {
  return typeof sessionStorage === "undefined" ? null : sessionStorage;
}

/**
 * The auth part of a request. Self-hosted: the CSRF header and the session
 * cookie, never a bearer. Operator: the bearer from this tab and no cookies.
 */
export function authHeaders(
  target: Exclude<Target, NoTarget>,
  store: TokenStore | null = defaultStore(),
): { headers: Record<string, string>; credentials: RequestCredentials } {
  if (target.kind === "self") return { headers: { [CSRF_HEADER]: "1" }, credentials: "same-origin" };
  const token = store?.getItem(OPERATOR_TOKEN_KEY);
  return { headers: token ? { Authorization: `Bearer ${token}` } : {}, credentials: "omit" };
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
