import type { VerifyInfo } from "@/lib/verify";
import type { AuthConfig, AuthKind, ServerInfo, Tool } from "@/types";

export type IdentityKind = Extract<AuthKind, { type: "identity_assertion" }>;

/** The two headers offered by name; anything else is a custom header. */
export const IDENTITY_HEADERS = ["X-Forge-Identity", "Authorization"] as const;

/** Limits the server applies (`crates/core/src/auth.rs`, `forge_hosted::identity`). */
const MIN_TTL = 30;
const MAX_TTL = 300;
const MAX_AUDIENCE = 512;
/** An HTTP header name (RFC 9110 token). */
const HEADER_NAME = /^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/;

export function identityDefaults(): IdentityKind {
  return { type: "identity_assertion", audience: "", header: "X-Forge-Identity", ttl_secs: 60 };
}

export function headerChoice(header: string): (typeof IDENTITY_HEADERS)[number] | "custom" {
  return IDENTITY_HEADERS.find((h) => h.toLowerCase() === header.trim().toLowerCase()) ?? "custom";
}

export function identityErrors(k: IdentityKind): { audience?: string; header?: string; ttl_secs?: string } {
  const errs: { audience?: string; header?: string; ttl_secs?: string } = {};
  const audience = k.audience.trim();
  if (!audience) errs.audience = "Enter the audience your API checks.";
  else if (audience.length > MAX_AUDIENCE) errs.audience = `At most ${MAX_AUDIENCE} characters.`;
  if (!HEADER_NAME.test(k.header.trim())) errs.header = "Enter a header name, like X-Forge-Identity.";
  if (!Number.isInteger(k.ttl_secs) || k.ttl_secs < MIN_TTL || k.ttl_secs > MAX_TTL)
    errs.ttl_secs = `Between ${MIN_TTL} and ${MAX_TTL} seconds.`;
  return errs;
}

/** Whether the config's secret also goes upstream (as `Authorization: Bearer`). */
export function secretSent(header: string): boolean {
  return header.trim().toLowerCase() !== "authorization";
}

/** What the upstream of an identity-assertion config needs to verify its tokens, and which tools send them. */
export function verifyInfoFor(
  cfg: AuthConfig,
  identity: NonNullable<ServerInfo["identity"]>,
  tools: Tool[],
): VerifyInfo & { tools: string[] } {
  const k = cfg.kind as IdentityKind;
  const using = tools.filter((t) => "auth_ref" in t.kind && t.kind.auth_ref === cfg.id);
  return {
    tool: using[0]?.name ?? "<tool name>",
    enabled: using.some((t) => t.enabled),
    jwks_url: identity.jwks_url,
    issuer: identity.issuer,
    audience: k.audience,
    header: k.header,
    ttl_secs: Math.min(MAX_TTL, Math.max(MIN_TTL, k.ttl_secs)),
    claims: identity.claims,
    tools: using.map((t) => t.name),
  };
}
