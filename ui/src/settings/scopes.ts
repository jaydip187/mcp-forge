/** What each operator permission allows, in the order the server lists them. */
export const SCOPES: Record<string, string> = {
  "tenants:read": "List and read tenants, projects, tools, members and domains.",
  "tenants:write": "Create, change, suspend and delete tenants; import projects; domains and branding.",
  "secrets:write": "Set, restore and delete tenants' secrets. Values can never be read back.",
  "keys:write": "Create, renew and revoke access keys for MCP servers.",
  "calls:read": "Read tool calls, including their arguments and errors.",
  "tokens:write": "List, create, regenerate and revoke operator tokens like this one.",
  "templates:read": "Read templates, their versions and rollouts.",
  "templates:write": "Create, publish and roll out templates; publish shared projects.",
  "members:write": "Add, change and remove a tenant's members, and create embed sign-in links.",
  "grants:write": "Disconnect apps that people connected to a tenant.",
  "audit:read": "Read the audit log.",
  "usage:read": "Read usage totals.",
  "webhooks:write": "List, add and remove webhooks.",
  "signing-keys:write": "Rotate the keys that sign identity tokens.",
  "credentials:write": "Create password reset links for members.",
  "projects:write": "Create, edit and delete projects and tools, and test them. In My projects, also see and answer calls waiting for approval.",
};
