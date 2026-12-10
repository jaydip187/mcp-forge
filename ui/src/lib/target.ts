/**
 * Which builder API the app talks to: the local server's `/api`
 * (self-hosted, session cookie + CSRF header) or one tenant's builder API
 * under the operator API (bearer operator token, no cookies). Builder pages
 * never see the difference: they pass the same `/projects/...` paths.
 */
export type Target = { kind: "self" } | { kind: "operator"; tenant: string };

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

/** The target every builder API call uses from now on. */
export function setTarget(t: Target) {
  current = t;
}

export function getTarget(): Target {
  return current;
}

/** The full URL for a builder API path such as `/projects`. */
export function apiUrl(target: Target, path: string): string {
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
  target: Target,
  store: TokenStore | null = defaultStore(),
): { headers: Record<string, string>; credentials: RequestCredentials } {
  if (target.kind === "self") return { headers: { [CSRF_HEADER]: "1" }, credentials: "same-origin" };
  return {
    headers: { Authorization: `Bearer ${store?.getItem(OPERATOR_TOKEN_KEY) ?? ""}` },
    credentials: "omit",
  };
}

/**
 * Operator mode: the server marked the page (`<meta name="forge-mode"
 * content="operator">`), or the hash names a tenant (`#/t/{slug}/...`).
 */
export function isOperatorMode(): boolean {
  if (typeof document === "undefined") return false;
  const meta = document.querySelector('meta[name="forge-mode"]');
  return meta?.getAttribute("content") === "operator" || /^#\/t\/[^/]/.test(window.location.hash);
}

/** The hash prefix for links: `#/t/{slug}` for a tenant, `#` self-hosted. */
export function hashPrefix(target: Target = current): string {
  return target.kind === "operator" ? `#/t/${encodeURIComponent(target.tenant)}` : "#";
}
