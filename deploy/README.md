# Hosted mode (preview)

Hosted mode runs one mcp-forge for many tenants (workspaces) on Postgres. Each tenant has its own
projects, tools, sealed secrets, access keys and call log. Row-level security keeps tenants apart
in the database, and every MCP request and tool call is checked against its tenant.

It is a preview: the operator drives everything through an HTTP API. There is no tenant portal
yet.

## What you need

- Postgres 16 or newer.
- A build with the `hosted` feature: `cargo build --release -p mcp-forge --features hosted`, or
  `docker build --build-arg FEATURES=hosted -t mcp-forge:hosted .`
- A key-encryption key (KEK) that wraps each tenant's data key: an AWS KMS key, or a local key
  file for trying it out.
- A base domain whose subdomains point at the server (`acme.mcp.example.com`), or path routing
  (`https://mcp.example.com/t/acme/mcp/crm`).

## Set up the database

Two roles, created once by a superuser (see [`postgres-roles.sql`](postgres-roles.sql)):

| Role | Row-level security | Used for |
|---|---|---|
| `forge_app` | applies (`NOBYPASSRLS`) | all tenant traffic |
| `forge_operator` | bypassed (`BYPASSRLS`) | the operator API and cross-tenant lookups |

```sh
psql "$ADMIN_URL" -v app_password=… -v operator_password=… -f deploy/postgres-roles.sql
MCP_FORGE_MIGRATE_DATABASE_URL=postgres://owner@db/mcp_forge mcp-forge migrate
```

`migrate` runs as the database owner and grants the two roles their rights. mcp-forge refuses to
start when the schema isn't migrated, when `forge_app` can bypass row-level security (or is a
superuser), or when `forge_operator` can't.

## Generate a local KEK

```sh
openssl rand -hex 32 > kek.hex
chmod 600 kek.hex
```

Use `MCP_FORGE_KMS=local:/path/kek.hex` for this file. In production use
`MCP_FORGE_KMS=aws-kms:arn:aws:kms:<region>:<account>:key/<id>`; credentials come from the usual
`AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN` variables. Losing the KEK
loses every sealed secret.

## Start

```sh
mcp-forge serve --mode hosted --bind 0.0.0.0:7410
```

| Variable | Meaning |
|---|---|
| `MCP_FORGE_DATABASE_URL` | Postgres URL as `forge_app` |
| `MCP_FORGE_OPERATOR_DATABASE_URL` | Postgres URL as `forge_operator` |
| `MCP_FORGE_BASE_DOMAIN` | `mcp.example.com`: tenants are `<tenant>.mcp.example.com`, or `/t/<tenant>/…` on the base domain itself |
| `MCP_FORGE_KMS` | `aws-kms:<key arn>` or `local:<path>` |
| `MCP_FORGE_PUBLIC_SCHEME` | `https` (default) or `http`, for the URLs mcp-forge shows |
| `MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN` | at least 32 characters; use it to create scoped operator tokens, then remove it |
| `MCP_FORGE_PURGE_GRACE_DAYS` | days a deleted tenant is kept before it is purged (default 30) |

Put TLS in front of it (a load balancer or reverse proxy). To try it on one machine, use
[`deploy/compose.hosted.yml`](compose.hosted.yml): Postgres plus mcp-forge with path
routing on `localhost`.

## Operator quick start

The operator API lives at `/operator/v1` on the base domain. Its OpenAPI document is at
`/operator/v1/openapi.json`. Errors look like `{"error": {"code", "message", "type"}}`.

```sh
API=https://mcp.example.com/operator/v1
BOOT=$MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN

# A scoped operator token (mcpop_…), shown once.
curl -s -X POST $API/tokens -H "Authorization: Bearer $BOOT" \
  -H 'content-type: application/json' \
  -d '{"name":"ops","scopes":["tenants:read","tenants:write","secrets:write","keys:write","calls:read"]}'
TOKEN=mcpop_…

# 1. A tenant.
curl -s -X POST $API/tenants -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"slug":"acme","name":"Acme"}'

# 2. A project from a bundle (`mcp-forge export` writes one). Dry run first, then for real.
BUNDLE=$(jq -Rs . < crm.yaml)
curl -s -X POST "$API/tenants/acme/projects" -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d "{\"slug\":\"crm\",\"name\":\"CRM\",\"bundle\":$BUNDLE}"
curl -s -X POST "$API/tenants/acme/projects?dry_run=false" -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d "{\"slug\":\"crm\",\"name\":\"CRM\",\"bundle\":$BUNDLE}"

# 3. The secrets the import listed under policy.secrets_to_provide.
curl -s -X PUT $API/tenants/acme/secrets/CRM_TOKEN -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"value":"…"}'

# 4. Enable the tools that were imported disabled (policy.needs_setup).
curl -s -X PATCH $API/tenants/acme/projects/crm/tools/list_contacts \
  -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' -d '{"enabled":true}'

# 5. An access key for the agent (mcpf_…), shown once.
curl -s -X POST $API/tenants/acme/projects/crm/keys -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"name":"claude"}'

# 6. The MCP URL to give the agent.
curl -s $API/tenants/acme/mcp-endpoints -H "Authorization: Bearer $TOKEN"
```

The agent connects to `https://acme.mcp.example.com/mcp/crm` with `Authorization: Bearer mcpf_…`.
A key works only on its own tenant.

## What a tenant may do

Each tenant has a policy (`PATCH /operator/v1/tenants/{t}` with a JSON merge patch on `policy`):

- **Egress:** `public` (any public host) or `allowlist` (listed hosts, `*.example.com` allowed).
  The allowlist applies to every call, so narrowing it affects tools that already exist.
  Private, loopback and link-local addresses are always refused, including after redirects and
  for OAuth token URLs. Database connections are checked the same way before each use, but
  the driver resolves the name again when it connects, so a name that changes its answer in
  between isn't caught. When you enable `db_connections`, also block private ranges from the
  server at the network level. `mongodb+srv://` isn't accepted; list the hosts instead.
- **Capabilities:** `db_connections`, `curated_write`, `run_sql`; all off by default. SQLite and
  DuckDB connections and `full_access` are never allowed.
- **Limits:** `requests_per_sec` and `burst` (MCP requests; over the limit gets HTTP 429 with
  `Retry-After`), `tool_calls_per_min`, `concurrent_calls`, `max_timeout_ms` and
  `max_response_bytes` (tool calls; over the limit gets an error result the agent can read).

Secrets are `sealed:` only: `env:` and `keyring:` references in a bundle become `sealed:` slots.
Values are encrypted with the tenant's data key and are never shown again; listing shows names,
versions and what uses them.

## Not in this preview

Operator templates, OAuth sign-in for upstream APIs (authorization code), a tenant portal and OIDC
sign-in, Redis fan-out and running more than one node.
