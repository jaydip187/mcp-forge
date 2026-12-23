# mcp-forge Helm chart (hosted mode)

Runs mcp-forge in hosted mode on Kubernetes: **api** nodes serve requests,
**worker** nodes run the background jobs (purges, template rollout catch-up,
call-log partitions). All nodes share one Postgres and one Redis.

## Before installing

1. An mcp-forge image (any build runs hosted mode); set `image.repository`/`image.tag`.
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

5. A certificate for `<baseDomain>` in `ingress.tls.secretName`.

## Install

```sh
helm install forge deploy/helm/mcp-forge \
  --set baseDomain=mcp.example.com \
  --set kms=aws-kms:arn:aws:kms:us-east-1:111122223333:key/… \
  --set serviceAccount.annotations."eks\.amazonaws\.com/role-arn"=arn:aws:iam::…:role/mcp-forge
```

Migrations run in a `pre-install,pre-upgrade` hook Job before any node starts.

## Upgrading from a version with tenant subdomains

The migration that removes them runs while the old pods still serve, and they can't use the changed
database: every page and MCP request answers 500 until the new pods take over. Stop them first. For a
release called `forge`:

```sh
# 1. Back up the database.
# 2. Stop the old pods. The autoscaler pauses while the api is at zero.
kubectl scale deployment forge-mcp-forge-api forge-mcp-forge-worker --replicas=0
kubectl wait --for=delete pod -l 'app.kubernetes.io/instance=forge,app.kubernetes.io/component in (api,worker)' --timeout=2m
# 3. Upgrade with your usual values, then start the pods: the chart leaves the api's count to the autoscaler.
helm upgrade forge deploy/helm/mcp-forge -f values.yaml
kubectl scale deployment forge-mcp-forge-api --replicas=3
kubectl scale deployment forge-mcp-forge-worker --replicas=2
```

`helm rollback` alone doesn't undo this: the old version needs the database backup too. The rest of
what changes is in [Tenant subdomains are gone](../../README.md#tenant-subdomains-are-gone).

## What it sets up

- Custom domains: `customDomains.dohUrl` (the TXT check's resolver) and `customDomains.catchAll`
  (a host-less ingress rule, so verified tenant domains reach the api). Certificates for them
  need an on-demand-TLS proxy asking `/internal/domains/allowed`; ingress-nginx can't do that.
- `userAgent` and `externalAuth.*` set `MCP_FORGE_USER_AGENT` and `MCP_FORGE_EXTERNAL_AS_*`.

- api Deployment (3 replicas, HPA 3–12 on CPU) and worker Deployment (2 replicas); non-root
  (uid 10001), read-only root filesystem, all capabilities dropped; `/healthz` readiness and
  `/livez` liveness.
- Service and Ingress for `<baseDomain>`, with proxy buffering off and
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
