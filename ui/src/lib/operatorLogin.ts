/** The operators' own sign-in pages, and the way back to the dashboard. */
export const OPERATOR_LOGIN = "/operator/login";
export const OPERATOR_FORGOT = "/operator/forgot-password";

/** Which page of the operator app `path` is. */
export function operatorPage(path: string): "login" | "forgot" | "dashboard" {
  return path === OPERATOR_LOGIN ? "login" : path === OPERATOR_FORGOT ? "forgot" : "dashboard";
}

/** The sign-in page that comes back to the dashboard page at `hash`. */
export function loginAddress(hash: string): string {
  return hash.startsWith("#/") && hash !== "#/" ? `${OPERATOR_LOGIN}?next=${encodeURIComponent(hash)}` : OPERATOR_LOGIN;
}

/** The dashboard page to go back to, or "" for the first one. Anyone may
 * have written the address, so only `#/…` counts: it can't leave the site. */
export function returnHash(search: string): string {
  const next = new URLSearchParams(search).get("next") ?? "";
  return next.startsWith("#/") ? next : "";
}
