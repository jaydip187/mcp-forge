import type { SignIn } from "./signIn";

export interface Session {
  tenant: { slug: string; name: string };
  person: { email: string | null; name: string | null };
  /** The username, for people who sign in with a password. */
  login: string | null;
  can_change_password: boolean;
  /** The signed-in member's id (an admin's own keys are owned by it). */
  member_id: string;
  role: "admin" | "member";
  /** Shown once: who reset this admin's password, and when. */
  notice?: { reset_by: string; reset_at: string } | null;
  csrf: string;
  base: string;
  pages: string[];
  /** What the provider lets admins build themselves (admins only). */
  self_service?: { http_tools: boolean; db_connections: boolean } | null;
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
  /** The missing secret is the provider's to set; it isn't named. */
  waiting_on_provider: boolean;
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
  /** Given when a password administrator was invited; not for signing in. */
  contact_email: string | null;
  subject: string | null;
  /** Set for admins who sign in with a password. */
  login: string | null;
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
  /** Who the key acts for; `null` for keys made before owners existed. */
  owner: KeyOwner | null;
}

/** A key that acts for the signed-in person. */
export type MyKey = Pick<AccessKey, "name" | "prefix" | "created_at" | "last_used_at" | "expires_at"> & { project: string };

export type KeyOwner = { user: string } | { member: string };

/** Someone who uses the servers with access keys, and may have a sign-in. */
export interface PortalUser {
  id: string;
  login: string;
  display_name: string;
  /** Null for users added before emails were asked for. */
  email: string | null;
  projects: string[] | null;
  sign_in: SignIn;
  created_at: string;
  created_by: string | null;
}

export interface Methods {
  oauth: boolean;
  external_jwt: boolean;
  api_key: boolean;
}

/** The provider's ceiling, the workspace's choice within it. */
export interface Inbound {
  ceiling: Methods & { key_max_days: number | null };
  choice: Methods;
  external_jwt_available: boolean;
}

export interface ConnectEntry {
  project: string;
  name: string;
  endpoint: string;
  methods: ("oauth" | "external_jwt" | "api_key")[];
}

/** A one-time link (invite or reset). */
export interface OneTimeLink {
  url: string;
  expires_at: string;
}

/** A sample identity assertion, made for the calling admin. */
export interface SampleAssertion {
  token: string;
  header: Record<string, unknown>;
  claims: Record<string, unknown>;
  http_header: string;
}

export interface Grant {
  id: string;
  client_name: string;
  project: string | null;
  subject_email: string | null;
  /** The username, for people who sign in with a password. */
  subject_login: string | null;
  created_at: string;
  last_used_at: string | null;
}

/** A custom domain the workspace is (or will be) served on. */
export interface Domain {
  domain: string;
  verified: boolean;
  verified_at: string | null;
  created_at: string;
  checked_at: string | null;
  last_error: string | null;
  verify_token: string;
  txt_name: string;
  txt_value: string;
  cname_target: string;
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
