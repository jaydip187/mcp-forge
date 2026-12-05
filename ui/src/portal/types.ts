export interface Session {
  tenant: { slug: string; name: string };
  person: { email: string | null; name: string | null };
  role: "admin" | "member";
  csrf: string;
  base: string;
  pages: string[];
}

export interface ProjectSummary {
  slug: string;
  name: string;
  mcp_url: string;
  template: { slug: string; version: number } | null;
  tools: number;
  enabled_tools: number;
  needs_setup: number;
  missing_secrets: string[];
}

export interface PortalTool {
  name: string;
  description: string;
  enabled: boolean;
  needs_setup: boolean;
  /** Fields the template lets this workspace change; `null` for tools not from a template. */
  overridable: string[] | null;
}

export interface ProjectDetail {
  slug: string;
  name: string;
  mcp_url: string;
  template: { slug: string; version: number } | null;
  tools: PortalTool[];
  secrets: { name: string; description: string | null; set: boolean }[];
}

export interface SecretList {
  secrets: { name: string; version: number; set_at: string; restorable_until: string | null; used_by: string[] }[];
  missing: { name: string; projects: string[] }[];
}

export interface PortalMember {
  id: string;
  email: string | null;
  subject: string | null;
  role: "admin" | "member";
  projects: string[] | null;
  signed_in: boolean;
  created_at: string;
}

export interface AccessKey {
  id: string;
  name: string;
  prefix: string;
  tools: string[] | null;
  expires_at: string | null;
  created_at: string;
  created_by: string | null;
  last_used_at: string | null;
}

export interface Grant {
  id: string;
  client_name: string;
  project: string | null;
  subject_email: string | null;
  created_at: string;
  last_used_at: string | null;
}

/** An upstream account a person can connect for an MCP server's tools. */
export interface Connection {
  id: string;
  name: string;
  project: string;
  project_name: string;
  scopes: string[];
  connected: boolean;
  connected_at: string | null;
  expires_at: string | null;
}

export interface CallEntry {
  id: string;
  ts: string;
  tool_name: string;
  client: string | null;
  status: "ok" | "error" | "unknown_tool";
  duration_ms: number;
  error: string | null;
  api_key: string | null;
}
