# mcp-forge Helm chart (hosted mode)

Runs mcp-forge in hosted mode on Kubernetes: **api** nodes serve requests,
**worker** nodes run the background jobs (purges, template rollout catch-up,
call-log partitions). All nodes share one Postgres and one Redis.

## Before installing

1. An image built with `--build-arg FEATURES=hosted`; set `image.repository`/`image.tag`.
2. Postgres with the `forge_app` (no BYPASSRLS) and `forge_operator` (BYPASSRLS) roles —
   see `deploy/postgres-roles.sql`.
3. Redis (any managed Redis 6+). Without it, limits and tool-change notices are per node.
4. These Secrets in the release namespace (names and keys are values under `secrets`):

| Value | Default Secret / key | Holds |
|---|---|---|
| `secrets.databaseUrl` | `mcp-forge-db` / `app-url` | `postgres://forge_app:…@…/mcp_forge` |
| `secrets.operatorDatabaseUrl` | `mcp-forge-db` / `operator-url` | `postgres://forge_operator:…@…/mcp_forge` |
| `secrets.migrateDatabaseUrl` | `mcp-forge-db` / `owner-url` | the schema owner, for migrations |
| `secrets.redisUrl` | `mcp-forge-redis` / `url` | `redis://…` or `rediss://…` |
| `secrets.bootstrapToken` | `mcp-forge-operator` / `bootstrap-token` | operator API token (32+ chars) |
| `secrets.oidcClientSecret` | unset | with `oidc.issuer`, to sign people in |

5. A wildcard certificate for `*.<baseDomain>` and `<baseDomain>` in `ingress.tls.secretName`.

## Install

```sh
helm install forge deploy/helm/mcp-forge \
  --set baseDomain=mcp.example.com \
  --set kms=aws-kms:arn:aws:kms:us-east-1:111122223333:key/… \
  --set serviceAccount.annotations."eks\.amazonaws\.com/role-arn"=arn:aws:iam::…:role/mcp-forge
```

Migrations run in a `pre-install,pre-upgrade` hook Job before any node starts.

## What it sets up

- Custom domains: `customDomains.dohUrl` (the TXT check's resolver) and `customDomains.catchAll`
  (a host-less ingress rule, so verified tenant domains reach the api). Certificates for them
  need an on-demand-TLS proxy asking `/internal/domains/allowed`; ingress-nginx can't do that.
- `userAgent` and `externalAuth.*` set `MCP_FORGE_USER_AGENT` and `MCP_FORGE_EXTERNAL_AS_*`.

- api Deployment (3 replicas, HPA 3–12 on CPU) and worker Deployment (2 replicas); non-root
  (uid 10001), read-only root filesystem, all capabilities dropped; `/healthz` readiness and
  `/livez` liveness.
- Service and Ingress for `<baseDomain>` and `*.<baseDomain>`, with proxy buffering off and
  hour-long streams allowed (annotations in `ingress.annotations` are merged over these). Requests
  are not pinned to a node: MCP sessions restore from Redis wherever they land. To keep a session on
  one node anyway (saving the restore), hash on a value that is never empty — for ingress-nginx, add
  to the controller's `http-snippet`
  `map $http_mcp_session_id $forge_affinity { "" $request_id; default $http_mcp_session_id; }`
  and set `nginx.ingress.kubernetes.io/upstream-hash-by: "$forge_affinity"`. Hashing on the raw
  header sends every request without it (sign-in, the portal, new sessions) to a single pod.
- PodDisruptionBudgets for both roles.
- `networkPolicy.enabled: true`: ingress only from the ingress controller's namespace;
  egress to DNS, to `allowCIDRs` on `allowPorts` (Postgres, Redis, KMS), and otherwise to the
  public internet only — cluster, private, CGNAT and cloud-metadata ranges are denied.

Check a values file with `helm lint` and `helm template` before installing.
