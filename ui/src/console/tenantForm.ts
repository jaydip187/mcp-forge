/** The new-tenant form, checked with the server's rules before sending. */
export interface TenantForm {
  name: string;
  slug: string;
  /** The first admin's login; blank = no first admin. */
  adminLogin: string;
  externalRef: string;
  subdomainEnabled: boolean;
}

/** Names a new tenant may not take (they would shadow platform paths). */
export const RESERVED_SLUGS = [
  "admin",
  "api",
  "auth",
  "console",
  "mcp",
  "oauth",
  "operator",
  "static",
  "t",
  "www",
];

const MAX_LOGIN = 254;

/** Login rule: trimmed, 1–254 characters, no control characters, any text (never checked as an address). */
export function loginError(login: string): string | undefined {
  const l = login.trim();
  const n = Array.from(l).length;
  if (n === 0 || n > MAX_LOGIN) return `1 to ${MAX_LOGIN} characters.`;
  if (/\p{Cc}/u.test(l)) return "No control characters.";
  return undefined;
}

/** Problems by body field name (`name`, `slug`, `admin_login`). */
export function tenantErrors(f: TenantForm): Record<string, string> {
  const e: Record<string, string> = {};
  if (!f.name.trim()) e.name = "Give the tenant a name.";
  if (!f.slug) e.slug = "Required.";
  else if (f.slug.length > 64 || !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(f.slug))
    e.slug = "Lower-case letters, digits and single dashes, at most 64.";
  else if (RESERVED_SLUGS.includes(f.slug))
    e.slug = "That name is reserved; pick another.";
  // Blank (after trimming) means no first admin.
  if (f.adminLogin.trim()) {
    const l = loginError(f.adminLogin);
    if (l) e.admin_login = l;
  }
  return e;
}

/** The POST /tenants body; optional fields left blank are left out. */
export function tenantBody(f: TenantForm) {
  const body: {
    slug: string;
    name: string;
    admin_login?: string;
    external_ref?: string;
    subdomain_enabled: boolean;
  } = { slug: f.slug, name: f.name.trim(), subdomain_enabled: f.subdomainEnabled };
  if (f.adminLogin.trim()) body.admin_login = f.adminLogin.trim();
  if (f.externalRef.trim()) body.external_ref = f.externalRef.trim();
  return body;
}

/** The tenant's inbound method ceiling and key lifetime cap. */
export interface AccessForm {
  oauth: boolean;
  externalJwt: boolean;
  apiKey: boolean;
  /** Days, as typed; blank = no cap. */
  keyMaxDays: string;
}

export function accessErrors(a: AccessForm): Record<string, string> {
  const v = a.keyMaxDays.trim();
  if (!v) return {};
  const n = Number(v);
  if (!/^\d+$/.test(v) || n < 1 || n > 3650)
    return { keyMaxDays: "A whole number of days from 1 to 3650, or blank for no cap." };
  return {};
}

/** The PATCH /tenants/{t} body for the access card. */
export function accessBody(a: AccessForm) {
  const v = a.keyMaxDays.trim();
  return {
    policy: {
      inbound: {
        oauth: a.oauth,
        external_jwt: a.externalJwt,
        api_key: a.apiKey,
        key_max_days: v ? Number(v) : null,
      },
    },
  };
}

/**
 * A 422's `fields` as form field → message. A server field is looked up in
 * `map` whole, then by its last dotted part; unmapped ones keep that part.
 */
export function fieldErrors(
  fields: { field: string; message: string }[],
  map: Record<string, string> = {},
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const { field, message } of fields) {
    const last = field.split(".").pop() ?? field;
    const key = map[field] ?? map[last] ?? last;
    out[key] = out[key] ? `${out[key]} ${message}` : message;
  }
  return out;
}
