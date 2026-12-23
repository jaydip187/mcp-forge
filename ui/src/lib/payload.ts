/** What an upstream finds in an identity assertion; shared by the portal and the builder. */
import type { VerifyInfo } from "@/lib/verify";

/** Who a call can be for, and how the token names them. */
export const PAYLOAD_PEOPLE = [
  { who: "A user, with an access key or signed in", sub: "user|<user id>", login: true, email: "No" },
  { who: "An admin with a password", sub: "local|<tenant id>:<member id>", login: false, email: "If known" },
  { who: "Someone from your identity provider", sub: "<their id at the provider>", login: false, email: "If known" },
  { who: "Someone sent by your app's one-time link", sub: "embed|<the subject you sent>", login: false, email: "If you sent it" },
];

/** An example payload: this tool's own settings, with a made-up user. */
export function payloadExample(v: VerifyInfo, project = "orders"): string {
  const iat = 1798000000;
  return JSON.stringify(
    {
      iss: v.issuer,
      aud: v.audience,
      sub: "user|5f1c0d7e-3b52-4c1e-9a57-2f6f0c8f1b34",
      login: "ravi-acme",
      tenant: "acme",
      tenant_id: "0b9d3c52-6f0e-4a55-9a51-3f8f0f6f2a11",
      project,
      tool: v.tool,
      iat,
      exp: iat + v.ttl_secs,
      jti: "9f2c4e7a1b3d5f60718293a4b5c6d7e8",
    },
    null,
    2,
  );
}
