import type { ApiContext } from "./examples";

export interface RecipeStep {
  opId: string;
  note: string;
  body?: unknown;
  /** Its tenant and project come from an earlier step's answer, not from the ones chosen above. */
  fromEarlier?: boolean;
  query?: Record<string, string>;
}

export interface Recipe {
  id: string;
  title: string;
  intro: string;
  steps: RecipeStep[];
}

/** The set-up guide makes its own tenant and project, so it names them. */
export const SETUP_CONTEXT: ApiContext = { tenant: "acme", project: { id: "PROJECT_ID", slug: "orders" } };

const BUNDLE = `version: 2
auth_configs:
- name: orders_api
  kind: { type: bearer }
  secret_ref: "sealed:ORDERS_TOKEN"
tools:
- name: list_orders
  description: List a customer's orders, newest first
  auth: orders_api
  kind: { type: http, method: GET, base_url: "https://api.example.com", path_template: /orders }
`;

export const RECIPES: Recipe[] = [
  {
    id: "set-up",
    title: "Set up a server",
    intro: "From nothing to an address an MCP client can use. The example makes a tenant called acme with one project.",
    steps: [
      {
        opId: "create-tenant",
        note: "Make the tenant and its first administrator. Send them the link in `invite.url`; it is shown only now.",
        body: { slug: "acme", name: "Acme", admin_login: "alex", admin_email: "alex@acme.example", policy: { inbound: { api_key: true } } },
      },
      {
        opId: "import-project",
        note: "Create the project from a file. Without `dry_run=false` this only reports what would happen. To get a file, export an existing project.",
        query: { dry_run: "false" },
        body: { slug: "orders", name: "Orders", bundle: BUNDLE },
      },
      { opId: "set-secret", note: "Set the secret the file names. Replace {name} with `ORDERS_TOKEN`.", body: { value: "the token for your API" } },
      { opId: "patch-tool", note: "Turn the tool on. Replace {tool} with `list_orders`.", body: { enabled: true } },
      { opId: "list-members", note: "Every access key acts for a person. Take the administrator's `id` from this answer." },
      {
        opId: "create-access-key",
        note: "Put that id in place of MEMBER_ID. The answer holds the key once. It works once the administrator turns access keys on in the tenant's portal, on the Access page.",
        body: { name: "claude-desktop", owner: { member: "MEMBER_ID" } },
      },
      { opId: "list-mcp-endpoints", note: "The address to give the MCP client, together with the key." },
    ],
  },
  {
    id: "keep-running",
    title: "Keep it running",
    intro: "Replace credentials before they expire, and look into failures.",
    steps: [
      { opId: "set-secret", note: "Replace a secret. Tools use the new value at once; the previous one can be restored for a while.", body: { value: "the new token" } },
      { opId: "list-access-keys", note: "Find the key to renew. Take its `id` from this answer." },
      {
        opId: "renew-access-key",
        note: "Make a new key and keep the old one working for a day, so clients can switch without a gap.",
        body: { grace_secs: 86400 },
      },
      { opId: "list-calls-by-slug", note: "Read the latest failed calls, with what was sent and why each failed.", query: { status: "error", limit: "20" } },
    ],
  },
  {
    id: "roll-out",
    title: "Roll out a change",
    intro: "Change a project once in My projects and update every tenant linked to it.",
    steps: [
      { opId: "list-shared-projects", note: "Find the project. Its `id` goes in place of {id} below." },
      { opId: "preview-publish", note: "See what changed and which tenants get it. Keep the `revision`." },
      {
        opId: "publish-shared-project",
        note: "Publish exactly what you previewed. If someone changed the project since, this answers 409; preview it again.",
        body: { revision: "REVISION_FROM_THE_PREVIEW" },
      },
      { opId: "list-assignments", note: "Check each tenant: `applied` is up to date, and `issue` says why an update failed." },
      {
        opId: "retry-assignment",
        note: "After fixing the cause, try that tenant again. Take both `tenant` and `project_id` from its row above.",
        fromEarlier: true,
      },
    ],
  },
  {
    id: "get-notified",
    title: "Get notified",
    intro: "Get a call when a tenant is suspended, a rollout finishes or a call needs approval, or every hour with usage totals.",
    steps: [
      {
        opId: "create-webhook",
        note: "Register your address. The answer holds the signing secret once.",
        body: { url: "https://hooks.example.com/events", events: ["tenant.suspended", "tenant.resumed", "template.rollout_completed", "approval.requested"] },
      },
    ],
  },
];

/** Checks that a webhook request came from this server. */
export const VERIFY_WEBHOOK = {
  js: `import { createHmac, timingSafeEqual } from "node:crypto";

// secret: the whsec_ value from the answer above
// header: the X-Forge-Signature header
// body: the raw request body, before any JSON parsing
export function verify(secret, header, body) {
  const [, t, v1] = /^t=(\\d+),v1=([0-9a-f]{64})$/.exec(header) ?? [];
  if (!t || Math.abs(Date.now() / 1000 - Number(t)) > 300) return false;
  const expected = createHmac("sha256", secret).update(t + "." + body).digest();
  return timingSafeEqual(expected, Buffer.from(v1, "hex"));
}`,
  python: `import hashlib, hmac, re, time

# secret: the whsec_ value from the answer above
# header: the X-Forge-Signature header
# body: the raw request body as bytes, before any JSON parsing
def verify(secret: str, header: str, body: bytes) -> bool:
    m = re.fullmatch(r"t=(\\d+),v1=([0-9a-f]{64})", header)
    if not m or abs(time.time() - int(m[1])) > 300:
        return False
    expected = hmac.new(secret.encode(), m[1].encode() + b"." + body, hashlib.sha256)
    return hmac.compare_digest(expected.hexdigest(), m[2])`,
};
