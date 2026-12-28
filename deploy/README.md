# Hosted mode (preview)

Hosted mode runs one mcp-forge for many tenants (workspaces) on Postgres. Each tenant has its own
projects, tools, sealed secrets, access keys and call log. Row-level security keeps tenants apart
in the database, and every MCP request and tool call is checked against its tenant.

It is a preview. The operator drives it through an HTTP API or the operator console; each
tenant's administrators and members use the tenant portal on their own site.

## What you need

- Postgres 16 or newer.
- Any mcp-forge build: hosted mode is no longer a build feature. (`--features hosted` and
  `--build-arg FEATURES=hosted` are still accepted and change nothing.)
- A key-encryption key (KEK) that wraps each tenant's data key: an AWS KMS key, or a local key
  file for trying it out.
- A base domain that points at the server, such as `mcp.example.com`: one DNS record and one
  certificate. Each tenant is at `https://mcp.example.com/t/{tenant}/`, and can add
  [its own domain](#custom-domains).

## Upgrade an existing install

A self-hosted install can become hosted without losing its projects. Sign in as an admin and
open **Upgrade to hosted** in the sidebar. You need a Postgres 14+ superuser URL (used for the
setup only, never stored), a database name, and the public address clients will use (no port:
hosted mode builds its links without one, so serve it on 80/443 or behind a proxy).

The upgrade checks everything first, then creates the `forge_app` and `forge_operator` roles
(or resets or uses existing ones), the database and its schema, a local KEK at
`{data_dir}/kek.hex` and a tenant. It copies every project (tools with their
on/off state, auth configs, connections, resources, prompts, settings), seals each `env:` and
`keyring:` secret under the tenant, carries access keys and admin passwords by their hashes, and
turns members into users who hold keys. Tools whose secret can't be read, or that use a SQLite or
DuckDB file, are turned off and listed. Finally it writes `{data_dir}/hosted.json` and restarts
with the same command, now in hosted mode, with `MCP_FORGE_DEFAULT_TENANT` set so
`/mcp/{project}` on the base domain keeps answering for existing clients.

It is one-way. SQLite is only read, and stays as a backup. Until `hosted.json` is written the
install is still self-hosted. After a failure, **Clean up** drops the database, the roles it
created and the key file. OAuth-connected clients must connect again, and clients that used
`MCP_FORGE_ADMIN_TOKEN` get a new access key per project. Save these keys before leaving the
completion page. They appear only once.
Imported tools become manual tools because the upgrade leaves the original specs behind.

The administrator who starts the upgrade in a signed-in session becomes the first dashboard
operator with all scopes. After restart, sign in at `https://{base}/` with the same
username and password. Direct tenant users to `https://{base}/t/{tenant}/` for their portal.
Existing MCP clients keep using `https://{base}/mcp/{project}`.
The dashboard and tenant accounts have independent passwords after the upgrade. If operator
setup fails, the server stays self-hosted.

An upgrade started at `POST /api/upgrade` with the self-hosted admin bearer token creates
no dashboard accounts. Follow the `operator_setup` instructions in the upgrade report to
[create the first operator locally](#dashboard-accounts). The report includes
`console_url`, `portal_url` and any replacement MCP keys. Neither upgrade path issues an
operator API token.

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

## Dashboard accounts

For a new or existing hosted deployment, use the new binary to run `mcp-forge migrate` as
the database owner first. Create a dashboard operator before rolling out the new browser
login. Run the account commands on the server with `MCP_FORGE_DATABASE_URL` and
`MCP_FORGE_OPERATOR_DATABASE_URL` set to the same roles as the service. After a
self-hosted upgrade the commands can read both from `hosted.json` in the service's data
directory. Use `--data-dir` if it differs from the default.

```sh
mcp-forge operator add alice --admin
mcp-forge operator add reader --scope tenants:read --scope calls:read
```

`--admin` grants all current scopes. For limited access, repeat `--scope` for each permission.
The command prompts for a password without echoing it. Use `--password-stdin` to read one
line from a secret manager. Start the service with `MCP_FORGE_UI=console+portal` and check
sign-in at `https://{base}/operator/login`. Existing bootstrap and scoped bearer credentials continue
to work for API clients.

To recover a forgotten password, run `mcp-forge operator passwd alice`. To disable sign-in,
run `mcp-forge operator disable alice`. Either action ends the account's dashboard sessions
across all nodes. Tenant logins and automation credentials are independent.

## Generate a local KEK

```sh
openssl rand -hex 32 > kek.hex
chmod 600 kek.hex
```

Use `MCP_FORGE_KMS=local:/path/kek.hex` for this file. In production use
`MCP_FORGE_KMS=aws-kms:arn:aws:kms:<region>:<account>:key/<id>`; credentials come from the usual
`AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN` variables. Losing the KEK
loses every sealed secret. Other key services are covered in [Keys](#keys).

## Start

```sh
mcp-forge serve --bind 0.0.0.0:7410
```

`serve` picks its mode at start: `--mode` / `MCP_FORGE_MODE` if given; otherwise hosted when
`MCP_FORGE_DATABASE_URL` (or `MCP_FORGE_OPERATOR_DATABASE_URL`) is set or the data directory
holds a `hosted.json` written by an [upgrade](#upgrade-an-existing-install); otherwise
self-hosted. Settings from flags and environment variables win over `hosted.json`, one by one.

| Variable | Meaning |
|---|---|
| `MCP_FORGE_DATABASE_URL` | Postgres URL as `forge_app` |
| `MCP_FORGE_OPERATOR_DATABASE_URL` | Postgres URL as `forge_operator` |
| `MCP_FORGE_BASE_DOMAIN` | `mcp.example.com`: each tenant is at `https://mcp.example.com/t/<tenant>/` |
| `MCP_FORGE_KMS` | `local:<path>`, `aws-kms:<key arn>`, `vault-transit:…`, `gcp-kms:…` or `azure-kv:…` (see [Keys](#keys)) |
| `MCP_FORGE_KMS_PREVIOUS` | KEKs replaced by `MCP_FORGE_KMS`, comma-separated, kept until every workspace key is rewrapped |
| `MCP_FORGE_PUBLIC_SCHEME` | `https` (default) or `http`, for the URLs mcp-forge shows |
| `MCP_FORGE_MODE` | `self-hosted` or `hosted`, to force a mode (optional; see above) |
| `MCP_FORGE_DEFAULT_TENANT` | a tenant whose projects are also served at the base domain's `/mcp/{project}`. An upgrade sets this to keep old client URLs working. In portal-only mode, `/` redirects to this tenant's portal. |
| `MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN` | at least 32 characters; use it to create scoped operator tokens, then remove it |
| `MCP_FORGE_PURGE_GRACE_DAYS` | days a deleted tenant is kept before it is purged (default 30) |
| `MCP_FORGE_OIDC_ISSUER` | your identity provider's issuer URL, for signing people in (optional; see [Sign-in and OAuth](#sign-in-and-oauth)) |
| `MCP_FORGE_OIDC_CLIENT_ID`, `MCP_FORGE_OIDC_CLIENT_SECRET` | the client mcp-forge signs in as; all three OIDC settings go together |
| `MCP_FORGE_OIDC_SCOPES` | scopes to ask for (default `openid email profile`) |
| `MCP_FORGE_TRUSTED_PROXIES` | comma-separated addresses of your load balancer or proxy; their `X-Forwarded-For` names the client for per-client rate limits |
| `MCP_FORGE_UI` | `portal` (default) serves the portal on each tenant's site. `console+portal` also serves the operator console at `{base}/`. `none` serves APIs only. |
| `MCP_FORGE_REDIS_URL` | `redis://…` or `rediss://…`; required to run more than one node (see [Running several nodes](#running-several-nodes)) |
| `MCP_FORGE_ROLE` | `all` (default), `api` or `worker` |
| `MCP_FORGE_CALL_LOG_RETENTION_DAYS` | days of tool calls kept (default 30); older whole months are dropped |
| `MCP_FORGE_METRICS_BIND` | `0.0.0.0:9464`: serve Prometheus metrics on this address, apart from the public port (off by default) |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | an OTLP/HTTP collector, e.g. `http://otel-collector:4318`: export traces (off by default) |

Put TLS in front of it (a load balancer or reverse proxy). To try it on one machine, use
[`deploy/compose.hosted.yml`](compose.hosted.yml): Postgres plus mcp-forge with path
routing on `localhost`.

## Operator quick start

The operator API lives at `/operator/v1` on the base domain. Its OpenAPI document is at
`/operator/v1/openapi.json` (sign-in or a token needed). Errors look like
`{"error": {"code", "message", "type"}}`. **Settings** in the operator console lists every
endpoint with its permission, parameters and examples in curl, JavaScript and Python, and has
step-by-step guides for running MCP servers.

Create the first token in the console under **Settings → API tokens**, or with the bootstrap
token as below.

```sh
API=https://mcp.example.com/operator/v1
BOOT=$MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN

# A scoped operator token (mcpop_…), shown once.
curl -s -X POST $API/tokens -H "Authorization: Bearer $BOOT" \
  -H 'content-type: application/json' \
  -d '{"name":"ops","scopes":["tenants:read","tenants:write","secrets:write","keys:write","calls:read","templates:read","templates:write","projects:write"]}'
TOKEN=mcpop_…

# 1. A tenant with its first admin, allowed to use access keys. The answer has the admin's
#    one-time invite link (24 hours): send it to them by hand; they set their own password.
curl -s -X POST $API/tenants -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"slug":"acme","name":"Acme","admin_login":"alice","admin_email":"alice@acme.com","policy":{"capabilities":{"http_tools":true},"inbound":{"oauth":true,"external_jwt":true,"api_key":true}}}'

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

# 5. An access key for the agent (mcpf_…), shown once. Every key acts for someone: here the
#    first admin (a member; the id comes from GET $API/tenants/acme/members). Keys work once
#    the admin turns access keys on in the portal (Access page).
curl -s -X POST $API/tenants/acme/projects/crm/keys -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"name":"claude","owner":{"member":"<member id>"}}'

# 6. The MCP URL to give the agent.
curl -s $API/tenants/acme/mcp-endpoints -H "Authorization: Bearer $TOKEN"
```

The agent connects to `https://mcp.example.com/t/acme/mcp/crm` with `Authorization: Bearer mcpf_…`.
A key works only on its own tenant.

### Operator tokens

A token works on every tenant, within its scopes: keep it on your own servers and never give one
to a customer. Only a hash is kept, so a token is shown once, when it is made or regenerated.
These need `tokens:write`, in the console or over the API:

| Request | Does |
|---|---|
| `GET /operator/v1/tokens` | lists tokens: name, first characters, scopes, created, last used, expiry |
| `POST /operator/v1/tokens` | creates one, with scopes the caller holds |
| `POST /operator/v1/tokens/{id}/regenerate` | replaces the token at once; name, scopes and expiry stay. An expired one needs a new `expires_at` |
| `DELETE /operator/v1/tokens/{id}` | revokes it at once |

The bootstrap token isn't listed: it lives in the configuration. Remove it once you have a
dashboard account or a token.

## What a tenant may do

Each tenant has a policy (`PATCH /operator/v1/tenants/{t}` with a JSON merge patch on `policy`):

- **Egress:** `public` (any public host) or `allowlist` (listed hosts, `*.example.com` allowed).
  The allowlist applies to every call, so narrowing it affects tools that already exist.
  Private, loopback and link-local addresses are always refused, including after redirects and
  for OAuth token URLs. Database connections are checked the same way before each use, but
  the driver resolves the name again when it connects, so a name that changes its answer in
  between isn't caught. When you enable `db_connections`, also block private ranges from the
  server at the network level. `mongodb+srv://` isn't accepted; list the hosts instead.
- **Capabilities:** `db_connections`, `curated_write`, `run_sql`, `http_tools`; all off by default. SQLite and
  DuckDB connections and `full_access` are never allowed.
- **Limits:** `requests_per_sec` and `burst` (MCP requests; over the limit gets HTTP 429 with
  `Retry-After`), `tool_calls_per_min`, `concurrent_calls`, `max_timeout_ms` and
  `max_response_bytes` (tool calls; over the limit gets an error result the agent can read).

Secrets are `sealed:` only: `env:` and `keyring:` references in a bundle become `sealed:` slots.
Values are encrypted with the tenant's data key and are never shown again; listing shows names,
versions and what uses them.

## Templates

A template is a project you define once and give to many tenants. Each tenant gets its own copy
(an *instance*) with its own variable values and secrets. When you publish a new version, each
instance moves to it and keeps the edits the template allows it to keep.

### The template file

A template is a version 2 bundle file (what `mcp-forge export` writes) with three more sections:

```yaml
version: 2
variables:
  api:    { type: url, description: "The customer's API root" }
  region: { type: enum, values: [us, eu], default: us }
secrets:
  key: { description: "The customer's API key" }
overridable: [description, enabled]   # what instances may change; leave it out for the default
auth_configs:
- name: crm
  kind: { type: api_key, location: header, name: x-api-key }
  secret_ref: "{{secret.key}}"
tools:
- name: list_items
  key: list                  # stable identity across versions; defaults to the name
  overridable: [description] # per tool, replaces the template's list
  description: List items
  auth: crm
  kind:
    type: http
    method: GET
    base_url: "{{var.api}}/v1"
    path_template: /items
    params:
    - { name: region, location: query, fixed_value: "{{var.region}}" }
resources: []
prompts: []
```

- **Variables** are `url` (http or https, no user name or password), `string` or `enum`, with an
  optional `default`. Values can't contain `{{`, `}}` or line breaks.
- **Secrets** are slots each tenant fills with `PUT /tenants/{t}/secrets/{name}`. They are always
  that tenant's own sealed secrets: a template can't use an operator-wide secret.
- **Placeholders** are allowed only where a value picks where a call goes or which secret it
  uses: `{{var.NAME}}` in a tool's `base_url` or GraphQL `endpoint`, a parameter's
  `fixed_value`, and an auth config's `token_url`, `audience` and `username`; `{{secret.NAME}}`
  only as the whole `secret_ref` of an auth config or `dsn_ref` of a connection. Anywhere an
  agent reads text (names, descriptions, SQL, prompts) a placeholder is refused, so a variable
  can't be used to inject instructions. Prompts keep their own `{{argument}}` syntax.
- **Overridable** fields default to `enabled`, `description`, `tags`, `response_shape` and
  `require_approval`. `kind.base_url`, `kind.auth_ref`, `kind.path_template` and `kind.params`
  are never overridable, and tools other than HTTP ones can only list the top-level fields.

A plain bundle (for `POST /tenants/{t}/projects` with `bundle`) can't have these sections.

### Versions

`POST /templates/{template}/versions` adds a draft. It must already pass the publish checks
(placeholders only in allowed fields, every variable and secret declared, every declared secret
used, and the file valid as a bundle); errors come back as 422 with the field paths. Publishing
(`POST …/versions/{n}/publish`) makes a version permanent. Drafts can be deleted; published
versions can't.

### Instances

```sh
# Template and first version (scopes templates:write).
curl -s -X POST $API/templates -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"slug":"crm","name":"CRM","rollout":"auto"}'
DOC=$(jq -Rs . < crm-template.yaml)
curl -s -X POST $API/templates/crm/versions -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d "{\"document\":$DOC}"
curl -s -X POST $API/templates/crm/versions/1/publish -H "Authorization: Bearer $TOKEN"

# A tenant's instance (tenants:write and templates:read). Dry run first, then for real.
curl -s -X POST "$API/tenants/acme/projects?dry_run=false" -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"slug":"crm","name":"CRM","template":"crm","variables":{"api":"https://acme.example.com"}}'

# Its secret, then turn on the tools listed under policy.needs_setup (or re-apply with /update).
curl -s -X PUT $API/tenants/acme/secrets/key -H "Authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' -d '{"value":"…"}'
curl -s -X POST $API/tenants/acme/projects/crm/update -H "Authorization: Bearer $TOKEN"
```

- `POST /tenants/{t}/projects/{p}/update` with `{"to_version": n, "dry_run": true}` (both
  optional) moves an instance to a version: the latest published one by default, or an older one
  to roll back. It checks the tenant's policy like a bundle import.
- `PATCH /tenants/{t}/projects/{p}/instance` changes `variables` (applied at once; `null` unsets
  one), `rollout`
  (`manual`, `auto`, or `template` to follow the template) and `keep_removed`.
- `PATCH /tenants/{t}/projects/{p}/tools/{tool}` changes `enabled`, `description`, `tags`,
  `response_shape` and `require_approval`; on a template tool only the overridable ones (422
  `"{field} is set by the template"` otherwise).
- `GET /tenants/{t}/projects/{p}/updates` lists every update attempt with its report.

What an update does: auth configs and connections are matched by name and changed in place;
tools are matched by key. A tool keeps the edits its new version still allows; an edit the
version no longer allows takes the template's value and is listed under `overrides_dropped`.
New tools are added (disabled while their secret isn't set). Tools the version removed are
deleted, or disabled when the instance has `keep_removed`. Resources and prompts become the
version's. Chain tools left calling a missing tool are listed under `broken_chains`. If the new
version needs a variable the instance has no value for, or the tenant's policy refuses it, the
update fails, is recorded with `ok: false`, and the instance stays on its version. A value for a
variable the version doesn't declare is kept (for a rollback) but not used.

### Rollout

A template's `rollout` is `manual` (you call `/update` per instance), `auto` or `staged`.
With `auto`, publishing
updates every instance that follows auto, in the background, 20 at a time. An instance that
fails is recorded and skipped. Instances can opt in or out of auto on their own. Rollouts cut
short by a restart resume when the server starts. `GET /templates/{template}/rollout` shows the
latest version, how many instances are on each version, and whether a rollout is running.
Agents connected to an updated project get `notifications/tools/list_changed`.

**Staged** rollouts send a new version to some tenants first. Create the template with a stage:

```json
{ "slug": "crm", "name": "CRM", "rollout": "staged",
  "stage": { "canaries": ["acme", "globex"], "percent": 10 } }
```

Publishing updates the canary tenants' instances, plus every tenant whose bucket
(`sha256(template_id ‖ tenant_id)` mod 100) is under `percent`. The choice is the same on every node
and run, and raising the percentage keeps everyone already picked. The rest wait until
`POST /templates/{template}/rollout/promote` (`templates:write`), which sends the latest published
version to every instance that follows the template. The next version starts with the stage again.
The rollout status shows `stage`: `canaries`, `percent`, `promoted_version` and `phase` (`canary` or
`everyone`). The stage is set when the template is created.

## Tenant admins, users and access keys

A tenant has two kinds of people. **Admins** sign in to the tenant portal with a login and
password and run the tenant. **Users** use the MCP servers, with access keys an admin gives them,
by signing in, or both, and their calls act as them. Nothing is ever emailed, so every credential
reaches a person as a one-time link or a key handed over by you or an admin.

**Usernames and slugs.** New users and password admins get the tenant's slug at the end of their
login, such as `ravi-acme`: forms show it, the API adds it, and a name sent in full isn't doubled.
Existing logins stay as they are. A tenant's slug can't be changed after it is created (422 `slug`);
for a wrong one, create a new tenant and delete the old one.

**The first admin.** Create the tenant with `"admin_login"` (any username) and `"admin_email"`
(required with it, kept as a contact, never used to sign in). The answer carries `invite.login`, what they sign in with, and `invite.url`, a one-time link valid for 24 hours;
the admin opens it and chooses a password. Passwords are at least 12 characters, not a common
password and not the login; they are stored with Argon2id. Five wrong passwords lock the login
for 15 minutes, never for good. Sign-in failures look the same for an unknown login and a
wrong password.

**More admins and lost passwords.** In the portal, an admin invites more admins (**Members →
Invite admin**) and gives another admin a reset link (valid 1 hour) that ends that admin's
sessions. A tenant whose only admin lost their password needs you: after support has checked
who is asking, `POST /operator/v1/tenants/{tenant}/members/{id}/reset-link` (scope
`credentials:write`) returns a link for them. The next sign-in shows who reset the password and
when, and the audit log records it. Nobody else ever sees or picks a password.

**Users.** Admins add users in the portal (**Users**): a login, an email, a display name and the MCP
servers they may use (all, or a list). A login names one person per tenant, across admins and
users. Removing a user deletes their keys at once, and their sign-in.

**Users who sign in.** A user has no sign-in until an admin turns on **Let them sign in** when
adding them, or chooses **Send set-password link** later. The link is shown once, works once and
lasts 24 hours; **Send reset link** (1 hour) replaces a lost password. Signed in, a user can
connect apps such as Claude, connect their own upstream accounts, answer their own approvals and
see their keys under **My keys**. They can't create or revoke keys, and there is no call log for
them, because it shows everyone's calls. **Turn off sign-in** ends their sessions and disconnects
the apps and accounts they connected; the user and their keys stay. The operator API lists each
user's `sign_in` as `none`, `invited` or `active`, but only the tenant's admins change it.

**Changing a password.** Anyone with a password changes it from the portal's sidebar
(`/auth/change-password` on the tenant's site). They stay signed in there and are signed out
everywhere else. People who sign in through your identity provider change it with the provider.

**Access keys.** Every new key has one owner, a user or an admin, and is for one project,
optionally only some tools. On every call the key must be unexpired, its owner must still exist
and still have that project, and the tenant must allow keys (below). Keys made before owners
existed keep working and show as "no owner". You can cap key lifetime per tenant
(`policy.inbound.key_max_days`: new keys expire then, and longer requests are refused) and renew
a key: `POST /operator/v1/tenants/{tenant}/projects/{project}/keys/{id}/renew`
`{"grace_secs": 86400}` issues a replacement with the same owner, project and tools, and the old
key keeps working for the grace period (default 24 hours, at most 7 days).

**Sign-in methods.** Three ways in: `oauth` (mcp-forge's own OAuth), `external_jwt` (tokens
from your [authorization server](#external-authorization-server)) and `api_key`. You set the
ceiling in the tenant's policy, `"inbound": {"oauth", "external_jwt", "api_key", "key_max_days"}`;
the tenant's admins switch methods on within it on the portal's **Access** page. A method works
only when both allow it; anything else gets the same 401 as a wrong key. New tenants start with
OAuth and external tokens on and keys off; tenants from before this change kept every method on.
Lowering the ceiling stops keys or tokens at once, and every change is audited.

**Connect and Verify.** The portal's **Connect** page gives admins, per MCP server, the URL and
ready-to-copy snippets (curl, Claude Desktop, JSON) for each method that is on, with the real key
right after it is made. **Verify** shows how a backend checks the
[identity assertion](#passing-the-person-upstream): JWKS URL, issuer, audience, header and claims,
code in Node, Python, Go, Rust and Java, and a sample assertion (marked `sample: true`, which
backends must refuse).

### User check

Adding a user, an administrator or a member needs their email. The product behind one of your
projects can also confirm that the person exists before anyone in a tenant is given that project.
Set it on the project, for every tenant it is shared with: in its **Settings** under **All
projects**, or with `projects:write` in the API. Tenants have nothing to set up.

| Under `/operator/v1/shared-projects/{id}/user-check` | |
|---|---|
| `GET` | the address, the project's slug and how many tenants have it |
| `PUT {"url": "https://…"}` | saves the address; the first time, the answer has the signing secret, shown once |
| `POST /secret` | a new signing secret; the old one stops at once |
| `POST /test {"tenant": "acme", "email": "…"}` | asks now, and adds nobody |
| `DELETE` | turns it off |

```
POST <address>        X-Forge-Signature: t=<unix seconds>,v1=<hex>
{"tenant_id": "7d0c…", "tenant": "acme", "project": "orders", "email": "ana@acme.example"}

200 {"exists": true}   or   200 {"exists": false}
```

`tenant_id` is always sent. The receiver must refuse a request without it and look only inside
that tenant. The signature is made like a [webhook's](#webhooks), with the project's own secret.
Private addresses are refused and redirects aren't followed.

It asks when someone is added, given more projects, or made an administrator (who can use every
project), and when a user's email changes. All the projects they gain are asked at the same time.
`false`, any other answer, or none in 5 seconds means nothing is saved: the operator API answers
422 on `email`, or 502 `user_check_failed`. Not asked: a new tenant's first administrator, embed
links, people who arrive with a token from your
[authorization server](#external-authorization-server), projects without an address, projects a tenant builds, copies and template projects, and
people who already have every project when another is shared.

While tenants have a project without an address, its pages in the dashboard show a warning.

**When you update:** `POST /tenants` with `admin_login` now needs `admin_email`, and
`POST /tenants/{tenant}/members` now needs `email` even with a `subject`. Change scripts that call
them. Run `mcp-forge migrate` first, as with every update.

## Sign-in and OAuth

**Addresses.** Everyone in every tenant signs in at `https://{base}/login` with their username
and password; mcp-forge finds the tenant and opens its portal. The same page links to one that
asks for the organization's short name (its slug) and opens that tenant's own sign-in page, for
people who use your identity provider. Operators sign in at
`https://{base}/operator/login`, and neither page accepts the other's accounts.

A tenant's `/auth/login` goes to `/login`, unless the tenant has a verified custom domain or its
own branding: then it keeps its own sign-in page, with its name and colours. Its people can use
`/login` too. Old links and bookmarks keep working.

A username from before the tenant's slug was added can exist in several tenants. If its password
fits more than one of them, `/login` shows the usual error, and the person signs in through
**Trouble signing in? Use your organization's own page**.

People connect MCP clients such as Claude to their tenant with OAuth instead of an access key.
Each tenant's site is its own OAuth authorization server: a client that gets a 401 from
`https://mcp.example.com/t/acme/mcp/crm` finds the tenant's metadata from the
`WWW-Authenticate` header, says which app it is, and sends the person to sign in and approve it.
The issuer is `https://mcp.example.com/t/acme`.

Claude, Claude Code and ChatGPT say which app they are with a client ID document: an `https`
address the server reads. This needs outbound HTTPS and DNS from the `all` and `api` nodes, direct
rather than through a proxy. Without that, set `MCP_FORGE_CLIENT_ID_DOCUMENTS=off`; they then
register themselves, as other clients do.

**Your identity provider.** Register one OIDC client (authorization code with PKCE, a client
secret) with a single redirect URI, `https://mcp.example.com/auth/oidc/callback` on the base
domain, and set the three `MCP_FORGE_OIDC_*` variables. mcp-forge accepts ID tokens signed
with RS256 or ES256. After sign-in the browser is handed to the tenant's site with a one-time
code; the session cookie belongs to that site only (`forge_session`
scoped to `/t/acme`, or `__Host-forge_session` on the tenant's own domain). Sessions end after 12 hours idle or
7 days.

**Members.** Only members of a tenant can sign in to it. Add them by email (linked the first
time they sign in with that email, verified by the provider; case doesn't matter) or by the
provider's subject. Send their `email` either way:

```sh
curl -X POST "$API/tenants/acme/members" -H "Authorization: Bearer $OP"   -H 'content-type: application/json'   -d '{"email": "alice@acme.com", "role": "member", "projects": ["crm"]}'
```

`role` is `admin` or `member`; `projects` limits which MCP servers a member may connect apps
to (leave it out for all). Narrowing a member's projects revokes their apps on the others;
removing a member ends their sessions and revokes every app they connected
(`PATCH`/`DELETE /tenants/{tenant}/members/{id}`).

**Embed links.** If people are already signed in to your own app, skip the identity provider:
`POST /tenants/{tenant}/embed-sessions` with their `subject` (and `email`, `name`, `role` to
create or update their membership) returns a one-time `url` that signs them in, valid for
`ttl_secs` (default 120, at most 300). `return_to` is a path on the tenant's site to land on.

**What people do.** In Claude, add a custom connector with the MCP URL
(`https://mcp.example.com/t/acme/mcp/crm`). Claude opens the sign-in page; after signing in
they see which app wants access, where it sends them back, the MCP server and who they are
signed in as, and choose Allow or Deny. The app then calls tools as them, while they remain a
member who may use that MCP server. Access tokens last an hour and refresh for 30 days.

**Connected apps.** `GET /tenants/{tenant}/grants` lists them (app, MCP server, who approved
it, last used); `DELETE /tenants/{tenant}/grants/{id}` disconnects one. A tenant can limit the
redirect hosts clients may register with its policy, for example
`"policy": {"oauth": {"redirect_hosts": ["claude.ai"]}}`. Client registration is rate limited
(10 a minute per address, 100 an hour per tenant); behind a proxy, set
`MCP_FORGE_TRUSTED_PROXIES` so addresses are the clients', not the proxy's.

**Audit log.** `GET /audit?tenant=acme` (scope `audit:read`) lists every change made through
the operator API (who, which route, which tenant, never the request body) and every approval
or denial on a consent page, newest first.

New operator scopes: `members:write`, `grants:write`, `audit:read`.

## Tenant portal and operator console

The **tenant portal** is the web page at the root of each tenant's site
(`https://mcp.example.com/t/acme/`).
People land there after signing in. Members see the MCP servers they may use, how to add each
one to Claude, Claude Code, VS Code and other clients, and the apps they've connected, which they
can disconnect. Administrators also set and replace secrets (values are write-only: never shown
back), turn tools on and off, add and remove members and limit them to some servers, issue and
revoke access keys, see every connected app, and read the call log. An administrator can't
remove or demote themselves, so a tenant always keeps one.

The page talks to `{site}/portal/api`, signed in with the session cookie; every write needs the
session's CSRF token, and is recorded in the audit log as `portal <METHOD> <route>` by
`person:<id>`.

The **operator console** is at `https://{base}/` when `MCP_FORGE_UI=console+portal`.
Existing `/console` bookmarks redirect there and keep their query string and selected tab.
Signed out, it goes to `/operator/login` and comes back to the same page. Sign in with your
[dashboard username and password](#dashboard-accounts). The console lists tenants (create, suspend,
resume, edit policy as JSON, see members and revoke connected apps), templates (add drafts,
publish, follow the rollout), the audit log and **Settings** (API tokens, the API reference and
MCP server guides). It uses the same `/operator/v1` API, so the
account's scopes apply.

The console is part of the mcp-forge app. Open a tenant and its projects open in the full
builder (tools, test console, calls, audit), working on that tenant's projects. Reading needs
`tenants:read` (call logs `calls:read`, a project's audit `audit:read`). Every edit needs the
`projects:write` scope. `GET /operator/v1/whoami` returns `name`, `scopes`, `home_tenant`
and either `account_id` for a session or `token_id` for an API client.

### My projects

**My projects**, first in the console's sidebar, holds the operator's own projects: build and
test them in the same builder, without making a tenant first. Underneath it is an ordinary
tenant (slug `my-projects`, or `my-projects-2`… when that is taken) that `serve` makes on first
start and marks with `external_ref` `mcp-forge:home`; it is left out of
`GET /operator/v1/tenants`, has every capability, public egress, and access keys as its only
sign-in. Every hosted key acts for someone, so it also has the user `operator`, who may use
every project: issue keys to that user (the project's Connect tab links to the key list, or
`POST /operator/v1/tenants/{home}/projects/{project}/keys` with `"owner": {"user": "<id>"}`). Its projects answer at the short address `https://{base}/mcp/{project}` (and
`/t/{slug}/mcp/{project}`); `https://{base}/` opens the console. After an
[upgrade](#upgrade-an-existing-install) the upgraded tenant plays this part instead and no
separate one is made.

A project in My projects goes to tenants three ways:

- **Existing project** (shared): one project, many tenants, updated only when you publish.
  `GET /operator/v1/shared-projects/{project}/preview` answers what is unpublished and a
  `revision`; `POST …/publish` `{"revision": "…"}` (`projects:write` and `templates:write`)
  publishes exactly that, or answers 409 if the project has changed since.
  `POST /operator/v1/tenants/{tenant}/assignments`
  `{"source_id": "…", "version": 2, "name": "GitHub", "slug": "github"}` (`projects:write`) links
  a tenant to the latest version. `GET …/shared-projects/{project}/assignments` lists each
  tenant's version and status (`applied`, `pending`, `setup_required`, `failed`), and
  `POST /operator/v1/tenants/{tenant}/assignments/{project}/retry` tries a failed one again. The
  tenant's copy takes only overrides (`enabled`, `description`, `tags`, `response_shape`,
  `require_approval`); other edits answer 403 `linked_project`. A version that no longer allows
  an override the tenant has fails for that tenant only, until the override is reset.
- **Copy to tenant** — `POST /operator/v1/tenants/{home}/projects/{project}/copy`
  `{"tenant": "acme", "slug": "optional-new-slug"}` (`projects:write`): a one-time copy of its
  tools, auth configs, connections, resources, prompts and settings, under the tenant's policy.
  Secrets go by name: the answer lists the names (`"secrets": ["GH_TOKEN"]`) the tenant must
  set. 409 when the tenant already has that slug.
- **Make template** — `POST /operator/v1/tenants/{home}/projects/{project}/template`
  `{"template": "github", "name": "GitHub", "changelog": "…"}` (`templates:write`): publishes the
  project as the next version of the template (made when new). Each `sealed:NAME` secret becomes
  the required slot `{{secret.NAME}}`; tenants on the template get it by its rollout.

### Operator builder API

The builder's API is mirrored for each tenant at `/operator/v1/tenants/{tenant}/api/...`, with
the same sub-paths as the self-hosted `/api`. It accepts a dashboard session or an operator
bearer token. Both use the same scope checks.

- Writes are checked against the tenant's policy: secrets must be sealed references, tool, auth
  and token URLs must pass the egress allowlist, and capability flags apply. A violation is a 422
  naming the field. A project's slug can't change (422 `slug`).
- A suspended or deleting tenant is read-only: writes get 409.
- Test runs count against the tenant's limits (429 with `Retry-After`), and private addresses
  are blocked.
- Every write is recorded in the operator audit log with the account or token ID and name, without
  bodies or secrets.
- OpenAPI and GraphQL spec import and re-import work for tenants; specs fetched by URL can't
  reach private addresses.
- Not available for tenants (404 `not_available_in_hosted_mode`): access keys, connected apps and upstream OAuth on the Connect tab, and Improve with Claude. The
  Users page is hidden. Calls waiting for approval are answered on the Approvals pages (see
  [Approvals](#approvals)), not in a tenant's builder.

Both are served with a strict content security policy (`default-src 'self'`,
`frame-ancestors 'none'`) and `no-store`. The portal is at `/t/{tenant}/` on the base
domain, and at the root of a tenant's own domain, where the console is never served.
`MCP_FORGE_UI=none` disables both pages.

## Running several nodes

Any number of identical nodes can share one Postgres and one Redis behind a load balancer.
Set `MCP_FORGE_REDIS_URL` on every node; through Redis they share:

- **Limits.** A tenant's request rate, tool-call rate and concurrent-call cap hold across all
  nodes, not per node. Rates use Redis's clock, so node clocks needn't agree. A crashed node's
  running-call slots free themselves after the tool timeout plus 5 s.
- **Tool changes.** A change made through any node reaches MCP sessions on every node
  (`notifications/tools/list_changed`).
- **MCP sessions.** Clients that keep an `Mcp-Session-Id` keep working when another node serves
  them (the session is kept 24 hours after it starts). Pinning sessions to a node is optional; if
  you do, hash on a value that is never empty (see the Helm chart README).

Redis holds nothing that can't be lost. If it is down or slow (over 50 ms for a limit check),
nodes keep serving with per-node limits and local change notices, `/healthz` reports
`"redis": "degraded"` (still 200), and a warning is logged at most once a minute. A node also
reports `degraded` while its tool-change subscription is down; it checks that subscription with a
heartbeat every 15 s and resubscribes after three are missed, and replaces its Redis connection
after three timeouts in a row (a flow dropped by a failover or an idle timeout never errors). Without
`MCP_FORGE_REDIS_URL` a node logs that limits are per node: run one node, or set it.

**Roles.** `--role api` nodes serve requests only; `--role worker` nodes serve only `/healthz`
and `/livez` and run the background jobs (purging deleted tenants and expired sign-ins,
finishing template rollouts cut short by a restart, keeping the call log's partitions). `all`
does both. Each job round takes a Postgres advisory lock, so with several workers a job runs on
one at a time.

**Call log.** Hosted nodes queue tool calls (up to 10 000) and write them in batches, so a tool
call never waits on its log row; if the queue is full the row is left out and a warning
logged; on shutdown the queue is written before the process exits. The table is partitioned by
month: workers keep two months ahead and drop whole months older than
`MCP_FORGE_CALL_LOG_RETENTION_DAYS`.

**Kubernetes.** [`deploy/helm/mcp-forge`](helm/mcp-forge) runs api and worker Deployments,
migrations as a pre-install/pre-upgrade hook, an Ingress set up for
long-lived streams, PodDisruptionBudgets, an HPA and an optional NetworkPolicy; see its
README for the Secrets it expects.

**Load test.** `cargo run --release --example loadgen -- --url
http://node-a:7410 --url http://node-b:7410 --tenants 20 --rate 10 --secs 20` (with
`MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN` set) creates tenants through the operator API, drives
`tools/list` at the given per-tenant rate and burst across the nodes (and `tools/call` with
`--upstream <url>`), and prints throughput, latency percentiles, 429s and errors. It creates real
tenants: point it at a test deployment.

## Usage for billing

The worker rolls the call log up into hourly totals per tenant, project and tool (calls, errors,
denied, rate-limited, total duration and response size, latency percentiles). Read them with a
token that has `usage:read`:

```sh
curl -H "Authorization: Bearer $OP" \
  "https://mcp.example.com/operator/v1/usage?tenant=acme&from=2026-12-01T00:00:00Z&to=2026-12-02T00:00:00Z&granularity=day"
# CSV for a spreadsheet (at most 100 000 rows):
curl -H "Authorization: Bearer $OP" -H "Accept: text/csv" "https://mcp.example.com/operator/v1/usage?from=…&to=…"
```

`granularity` is `hour` (default) or `day`; the range is at most 400 days (default: the last 24
hours). JSON is paged: pass `next_cursor` back as `cursor`. An hour's totals are final once the
hour is a few minutes old; the current hour is partial. After the worker was down, its next round
catches up on the hours it missed (up to 7 days back). `calls` counts every call, including denied
and rate-limited ones, which are also counted on their own.

## Approvals

An agent's call to a tool with **Require approval** on waits until a person answers it, for the
project's waiting time (5 minutes unless changed, 10 seconds to 1 hour). A client that can ask
(elicitation) asks too; the first answer counts.

| Who | Where | Which calls |
|---|---|---|
| A member | Approvals in the tenant's portal | their own, in projects they can use |
| A tenant administrator | Approvals in the tenant's portal | every call in the tenant, including those made with access keys |
| Your team, with `projects:write` | Approvals in the dashboard, or `/operator/v1/approvals` | My projects only |

- An approved call runs once, on the server that holds it, and the agent gets its result without
  calling again. Any node can take the answer; Redis isn't needed.
- **The agent's app has its own time limit**, often shorter than the waiting time. When it gives up
  or its connection drops, the call leaves the page within about 15 seconds and can't be approved. If
  the app tries again, that is a new call. Raise the app's limit if approvals take longer.
- A call isn't run if nobody answers, its tool changed meanwhile, the caller lost
  access, its server stopped or the database
  can't be reached. At most 100 calls wait per tenant.
- Arguments in fields named like secrets are hidden on the page; the others are kept in the database
  only until the call ends. The real ones stay in the memory of the server
  holding the call.
- The answer, who gave it and the wait are in the call log; answers given on a page are also in the
  audit log. `approval.requested` (below) tells you when a call waits and its client can't ask.

## Webhooks

Operators can be told when things happen. Create an endpoint with a `webhooks:write` token; its
signing secret is shown once:

```sh
curl -X POST -H "Authorization: Bearer $OP" -H "Content-Type: application/json" \
  -d '{"url":"https://billing.example.com/forge","events":["usage.hourly","tenant.suspended"]}' \
  https://mcp.example.com/operator/v1/webhooks
```

| Event | When | `data` |
|---|---|---|
| `tenant.suspended`, `tenant.resumed` | a tenant's status changes | `tenant_id`, `tenant`, `status` |
| `template.rollout_completed` | a template rollout finishes | template, version, updated and failed counts |
| `usage.hourly` | an hour has closed (about 5 minutes after it ends) | `tenant_id`, `tenant`, `hour`, `items` (the hour's totals per project and tool) |
| `approval.requested` | a call waits for approval and its client can't ask, or failed to | `approval_id`, `tenant_id`, `tenant`, `project`, `project_id`, `tool`, `asked_by`, `client`, `expires_at`, `url` (the Approvals page). Never the arguments |

`"*"` subscribes to every event. Each delivery is a `POST` of
`{"id", "type", "created_at", "data"}` with headers `X-Forge-Event`, `Idempotency-Key` (the same on
every retry: drop repeats) and `X-Forge-Signature: t=<unix seconds>,v1=<hex>`, where `v1` is the
HMAC-SHA256 of `<t>.<raw body>` keyed with the secret. Check it before trusting the body:

```python
import hmac, hashlib, time

def verify(secret: str, header: str, body: bytes, tolerance: int = 300) -> bool:
    parts = dict(p.split("=", 1) for p in header.split(","))
    t, sig = parts["t"], parts["v1"]
    if abs(time.time() - int(t)) > tolerance:
        return False
    mac = hmac.new(secret.encode(), f"{t}.".encode() + body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(mac, sig)
```

Any 2xx is success. Anything else, or no answer in 10 seconds, is retried with backoff (30 s,
doubling, at most 6 h apart) up to 20 times. Delivered and given-up deliveries are deleted after
30 days. Redirects are not followed, and endpoint addresses
pass the same egress checks as tools: no private or metadata addresses.

## Metrics and tracing

Set `MCP_FORGE_METRICS_BIND` to serve `/metrics` (Prometheus text) on its own port, which should not
be exposed publicly. It includes HTTP requests by route and status, MCP requests by method, tool
calls by status and their durations, rate-limit refusals, KMS calls, webhook deliveries, whether
Redis is degraded and how many call-log rows were dropped. Labels never carry tenant names or
secret values.

Set `OTEL_EXPORTER_OTLP_ENDPOINT` to export traces over OTLP/HTTP, as service `mcp-forge`. Each MCP request is a span (`mcp.request`) with tool calls under it
(`mcp.tool_call`); the trace id is stored with each logged call, so a call in the log can be found
in your tracing backend.

## Errors, logs and restarts

An internal error is answered with "Something went wrong. Reference A7F3K2QX.", in the
`X-Error-Reference` header and, for JSON, in `error.reference`. The same reference is in the log of the
node that answered, with the cause, the tenant, and the path or, for an agent's call, the server and tool.

`serve` logs to stderr and to a file a day in `logs` in the data directory, kept for 14 days and at
most 100 MB a day (`MCP_FORGE_LOG_FILES`, `MCP_FORGE_LOG_DIR`, `MCP_FORGE_LOG_KEEP_DAYS`). The Helm
chart turns the files off, since the cluster collects the output.

Let the service manager start a crashed server again: Kubernetes does, Docker with
`--restart unless-stopped`, systemd with `Restart=on-failure`. Where there is none, use
`serve --restart-on-crash`.

## Keys

`MCP_FORGE_KMS` names the KEK that wraps each workspace's data key:

| Form | Credentials |
|---|---|
| `local:/path/kek.hex` | the file (testing only) |
| `aws-kms:arn:aws:kms:<region>:<account>:key/<id>` | `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN` |
| `vault-transit:https://vault:8200/<mount>/<key>` | `VAULT_TOKEN` |
| `gcp-kms:projects/<p>/locations/<l>/keyRings/<r>/cryptoKeys/<k>` | `GOOGLE_OAUTH_ACCESS_TOKEN`, or the GCE/GKE metadata server |
| `azure-kv:https://<vault>.vault.azure.net/keys/<name>` | `AZURE_ACCESS_TOKEN`, or managed identity |

**Changing the KEK.** Set `MCP_FORGE_KMS` to the new KEK and `MCP_FORGE_KMS_PREVIOUS` to the old one,
then restart. The worker rewraps every workspace key, and every webhook and user check signing
secret, under the new KEK when it starts (and checks daily); once its log says the keys were rewrapped, remove
`MCP_FORGE_KMS_PREVIOUS` and retire the old KEK. A key rotated inside Vault, Google Cloud KMS or AWS KMS needs no change here.

**Rotating a workspace's key.** `POST /operator/v1/tenants/{tenant}/rotate-key` (`tenants:write`)
gives the workspace a new data key and reseals every stored secret under it. Other nodes notice
the next time a secret doesn't open with the key they cached, and read the keys again; secrets are
always written with the current key.

**Secret versions.** Replacing a secret keeps the value it replaced for 7 days.
`GET /operator/v1/tenants/{tenant}/secrets/{name}/versions` lists the kept versions (never values),
and `POST …/secrets/{name}/restore` makes the previous value active again as a new version, so a
restore can itself be undone. Workspace admins can do the same from the portal's Secrets page.

## Passing the person upstream

By default a tool reaches its API with the workspace's own credential: the API sees the
workspace, not who is asking. When people connect with OAuth sign-in, tools can carry the
person upstream in three ways. A user's access key carries that user: the identity assertion
works for them (below). Per-person connections and token exchange need someone who signs in, so
they work with a user's key only once the user has a sign-in and has connected their account; for
anyone else the call fails with "a user's access key can't use it". A key with no owner carries nobody; tools using
any of these fail with "tool `x` needs a signed-in person: connect with OAuth sign-in, not an
access key".

**A signed identity assertion** (for APIs you run). Auth kind `identity_assertion`:

```yaml
auth_configs:
- name: who
  kind: { type: identity_assertion, audience: "https://api.example.com" }  # header: X-Forge-Identity, ttl_secs: 60 (30–300)
  secret_ref: "{{secret.service_key}}"
```

Each call carries a fresh ES256 JWT in `X-Forge-Identity` (and the secret as
`Authorization: Bearer …`). With `header: Authorization` the JWT is the bearer token and the
secret isn't sent. Claims: `iss` (`https://{base domain}`), `aud`, `sub`, `login` (users
only), `email` (when known), `tenant`, `tenant_id`, `project`, `tool`, `iat`, `exp`, `jti`, and
`sample: true` on test tokens only.

| Person | `sub` | `login` |
|---|---|---|
| A user, with an access key or signed in | `user\|{user id}` | yes |
| An admin with a password | `local\|{tenant id}:{member id}` | no |
| Someone from your identity provider | their subject at the provider | no |
| Someone sent by your app's one-time link | `embed\|{subject}` | no |

Only people from your own provider get an unprefixed `sub`, so nobody else can pass for them.
Recognise people by `sub` together with `tenant_id`. Verify it against `https://{base domain}/.well-known/jwks.json` (served on every
host, cached 5 minutes), checking `iss`, `aud` and `exp`:

```python
import jwt  # PyJWT
keys = jwt.PyJWKClient("https://mcp.example.com/.well-known/jwks.json")
claims = jwt.decode(token, keys.get_signing_key_from_jwt(token).key, algorithms=["ES256"],
                    audience="https://api.example.com", issuer="https://mcp.example.com")
```

The signing key is created on first use and wrapped with the KEK.
`POST /operator/v1/signing-keys/rotate` (`signing-keys:write`) starts a new one; the old key stays
in the JWKS for 7 days, so assertions signed just before keep verifying. Nodes pick up a new key
within 5 minutes.

**Each person's own account** (GitHub, Google, …). Auth kind `oauth2_authorization_code` works in
hosted mode with tokens kept per person: each member opens **Connections** in the portal and
clicks Connect, signs in at the provider, and from then on their calls carry their own token
(refreshed when it expires). Register `https://{base domain}/t/{tenant}/portal/oauth/callback`
(on a tenant's own domain, `https://{domain}/portal/oauth/callback`) as the redirect URI
at the provider. A started connection is valid for 10 minutes, once, for the person who started
it. Disconnecting forgets the token. Tokens are sealed with the workspace key; after the
workspace key is rotated twice, people connect again. `auth_url` and `token_url` must pass the
workspace's egress allowlist.

**Token exchange** (RFC 8693, for identity providers that can trust mcp-forge). Auth kind
`oauth2_token_exchange`:

```yaml
- name: sts
  kind:
    type: oauth2_token_exchange
    token_url: https://idp.example.com/oauth2/token
    client_id: mcp-forge
    audience: https://api.example.com        # optional
    scopes: [orders:read]                    # optional
    subject_audience: https://idp.example.com # optional; aud of the subject token, default token_url
  secret_ref: "{{secret.sts_client_secret}}"
```

mcp-forge signs an assertion for the person and posts it as `subject_token` (type
`urn:ietf:params:oauth:token-type:jwt`) with the client's credentials; the access token it gets
back is sent as `Authorization: Bearer …` and cached per person until it expires. Configure the
identity provider to trust the issuer `https://{base domain}` and its JWKS URL above (Okta,
Keycloak and Entra ID support this for token exchange). `token_url` must pass the egress
allowlist.

The person kinds aren't available self-hosted (there are no people there).

## Custom domains

A tenant can be served on its own host name, such as `mcp.acme.com`, as well as at `/t/{tenant}/`.
Add one through the portal (**Domains**, administrators) or `POST /tenants/{tenant}/domains`
`{ "domain": "mcp.acme.com" }` (`tenants:write`). Each tenant can have 5. The answer gives two DNS
records to publish:

- `CNAME mcp.acme.com → {base domain}` (or whatever reaches your ingress);
- `TXT _domain-verify.mcp.acme.com = "domain-verify={token}"`. A domain added before this record
  existed keeps its `_mcp-forge.` record with `mcp-forge-verify={token}`; the answer always shows the
  right one.

`POST …/domains/{domain}/verify` (or **Check now**) looks the TXT record up through
DNS-over-HTTPS (`MCP_FORGE_DOH_URL`, default Cloudflare's JSON API). Unverified domains are checked
again every hour, and dropped after 7 days. Several tenants may claim a name, but once one verifies
it, nobody else can. An unverified domain is never served. Once verified, a domain stays verified: a later check that
fails only records why. Delete it to stop serving it.

A verified domain serves everything the `/t/{tenant}/` address does: MCP, the portal, OAuth (its
metadata names the domain) and sign-in. Sign-in through your identity provider starts on the base
domain, because only that can set the sign-in cookie, and comes back to the domain. Embed links and the MCP URLs the operator API lists
use the first verified domain. Removing a domain stops it within a minute on every node.

**Certificates.** mcp-forge doesn't issue them. Point an on-demand-TLS proxy at it and let it ask
`GET /internal/domains/allowed?domain={name}`: 200 for verified domains and the base domain, 404
otherwise. With Caddy:

```
{
  on_demand_tls {
    ask http://mcp-forge:7410/internal/domains/allowed
  }
}
https:// {
  tls { on_demand }
  reverse_proxy mcp-forge:7410
}
```

Traefik's equivalent is an HTTP provider plus its ACME TLS challenge. On Kubernetes, ingress-nginx
can't issue certificates on demand: put Caddy in front, or issue per-domain certificates yourself.
`customDomains.catchAll` in the Helm chart routes any host to the api.

**One address for many tenants.** Tenants without a domain of their own share the base domain, so
the browser sees them as one site. mcp-forge keeps them apart itself: a session cookie is sent only
under its tenant's path, and the server refuses it anywhere else. Give a tenant its own domain if you
need the browser to separate them too.

### Tenant subdomains are gone

Tenants used to be reachable at `acme.mcp.example.com` as well. That address now answers 404, and
`subdomain_enabled` is ignored. When you update an install that used it:

1. **Tenants' own domains first.** If a domain's CNAME points at `{tenant}.{base domain}`, change it to
   the base domain before you remove the wildcard DNS record, or it stops resolving.
2. **Back up the database, then stop every server before you update.** Older versions can't run
   against the updated database: every page and MCP request on them answers 500. With Helm, a plain
   `helm upgrade` changes the database while the old pods still serve, so
   [stop them first](helm/mcp-forge/README.md#upgrading-from-a-version-with-tenant-subdomains).
   To go back, restore the backup as well; the old version alone (or `helm rollback`) won't work.
3. Reconnect the apps that were connected at a subdomain, at `https://{base domain}/t/{tenant}/mcp/{project}`.
   Access keys keep working at the new address.
4. Send new invite and reset links in place of unused ones. People signed in at a subdomain sign in again.
5. If tenants use [your authorization server](#external-authorization-server), issue tokens whose
   audience is the new address.
6. For an API that people connect their own account to, register the new callback address,
   `https://{base domain}/t/{tenant}/portal/oauth/callback`.
7. In the audit log, a change made in a tenant's portal now has its full path as the target
   (`/t/acme/portal/api/…`, not `/portal/api/…`). Adjust anything that searches for the old form.

You can then remove the wildcard DNS record and certificate.

## Branding

### Your own brand

Set a product name, logo, browser icon, sign-in picture, main colour and light or dark theme on the
dashboard's **Branding** page. With a product name set, sign-in, the dashboard, tenant portals,
authorization pages and the server name in MCP clients show your brand instead of mcp-forge. A tenant
with a product name, logo or colour of its own keeps it.

- `GET/PUT/DELETE /operator/v1/branding` `{ product_name, primary_color, theme }`, where `theme` is
  `choice`, `light` or `dark`. `PUT` replaces all three; `DELETE` resets everything, images included.
- `PUT/DELETE /operator/v1/branding/{logo|icon|picture}` with the image as the body: PNG or WebP, at
  most 256 KiB, 64 KiB and 1 MiB. The images are public at `/brand/{logo|icon|picture}`.
- All need the `branding:write` permission. `operator add --admin` includes it.
- Commands, `MCP_FORGE_*` settings, `X-Forge-*` headers, logs, metrics and the program name in
  database connections keep the mcp-forge name.

When you update to the version that adds this:

1. Update every server together. One still on the old version keeps showing mcp-forge.
2. Accounts that held every permission get `branding:write`. Other accounts and all existing tokens
   don't: make a new account or token for them.
3. The error `type` in API answers is `/errors/{code}`, not `https://mcp-forge.dev/errors/{code}`.
   `code` and `message` are the same. Change anything that compares the whole address.
4. New custom domains use the `_domain-verify.` record. Existing ones keep theirs.
5. Apps that are already connected may show the old name until they reconnect.

### A tenant's own branding

Each tenant has a product name (at most 60 characters), a primary and an accent colour (`#rrggbb`)
and a logo (PNG or WebP, at most 256 KiB, recognised by its bytes; SVG is refused). The portal
recolours itself and shows the logo and name. The sign-in and consent pages show them too, along
with "Powered by" and your product name (mcp-forge until you set one). Only the operator can hide that line.

- Operator: `GET/PUT /tenants/{tenant}/branding`
  `{ product_name, primary_color, accent_color, hide_powered_by }`;
  `PUT /tenants/{tenant}/branding/logo` with the image as the body, and `DELETE` to remove it.
- Portal administrators: **Branding**, or the same routes under `/portal/api/branding`, without
  `hide_powered_by`.
- Public, on any tenant host: `GET /api/branding` and `GET /branding/logo`. The logo is served with
  `X-Content-Type-Options: nosniff` and cached for 5 minutes.

`MCP_FORGE_USER_AGENT` sets the User-Agent on every upstream request and webhook. The default is
`mcp-forge/{version}`, and `mcp-forge-webhooks` for webhooks. Set it when you use your own brand: the
owner of an API can see it in their logs.

## Tenant self-service

With the `http_tools` or `db_connections` capability, tenant administrators build their own MCP
servers in the portal (**MCP servers → New server**, then **Import bundle**), or through
`POST /portal/api/projects` `{ slug, name }`, `POST /portal/api/projects/{project}/import?dry_run=`
`{ bundle }` and `DELETE /portal/api/projects/{project}`. Imports are dry runs unless
`dry_run=false`. They go through the same checks as your own imports: the egress allowlist, the
allowed drivers (never SQLite or DuckDB), no `full_access`, and `run_sql` only when allowed. Auth
configs and HTTP, GraphQL and chain tools also need `http_tools`; database connections need
`db_connections`. Projects made from a template stay yours: importing into one, or deleting it,
answers 409.

## External authorization server

If you already run an identity provider that issues access tokens, MCP clients can use its tokens
directly. Set:

| Setting | Default | |
|---|---|---|
| `MCP_FORGE_EXTERNAL_AS_ISSUER` | (off) | The tokens' `iss` |
| `MCP_FORGE_EXTERNAL_AS_JWKS_URL` | `{issuer}/.well-known/jwks.json` | Its signing keys |
| `MCP_FORGE_EXTERNAL_AS_TENANT_CLAIM` | `tenant` | The claim holding the tenant's slug |
| `MCP_FORGE_EXTERNAL_AS_EMAIL_CLAIM` | `email` | The claim holding the person's email |

A token is accepted when it is RS256 or ES256 (anything else is refused), comes from the issuer,
hasn't expired (`exp` is required; `nbf` and `iat` are checked with 60 s of skew), has a `sub`,
and its `aud` is the MCP server's URL (`https://{tenant host}/mcp/{project}`) or the tenant's
origin. The tenant claim must also equal the tenant's slug, so a token for one tenant never works
at another. Anything else gets the usual 401 pointing at the resource metadata, which lists your
issuer first and the built-in authorization server second.

The person becomes a member on first use, or picks up a pending invite for their email. Their
calls carry them upstream like any signed-in person, with their bare `sub`. The key set is cached
for 10 minutes; a token signed with a key it doesn't know triggers at most one fetch a minute. The
built-in authorization server keeps working alongside.

## Not in this preview

Editing template instances from the portal
(administrators can set secrets and switch tools, not change variables or overrides), changing a
staged template's stage after it is created, tenant-created tools inside template-backed projects,
per-tenant identity providers, resuming an interrupted stream on another node, usage-based limits or invoices (usage is reported,
not enforced or billed), and metrics or traces per tenant.
