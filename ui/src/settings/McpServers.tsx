import type { Whoami } from "@/api";
import { CopyBlock } from "@/components/CopyBlock";
import { ErrorBanner } from "@/components/ErrorBanner";
import { McpAddress } from "@/components/McpAddress";
import { Panel } from "@/components/Panel";
import { MethodLabel } from "@/components/RequestLine";
import { Segmented } from "@/components/Segmented";
import { Skeleton } from "@/components/ui/skeleton";
import type { ConsoleClient } from "@/console/client";
import { useOp } from "@/console/useOp";
import { consoleHref } from "@/lib/nav";
import { buildSnippets } from "@/lib/snippets";
import { tenantEndpointUrl } from "@/pages/ConnectTab";
import { Prose } from "./ApiReference";
import { LANGS, snippet, type ApiContext, type Lang } from "./examples";
import { RECIPES, SETUP_CONTEXT, VERIFY_WEBHOOK } from "./recipes";
import { tabOf, type Operation } from "./spec";

export function McpServers({
  client,
  who,
  ctx,
  baseUrl,
  operations,
  lang,
  onLang,
}: {
  client: ConsoleClient;
  who: Whoami;
  ctx: ApiContext;
  baseUrl: string;
  operations: Operation[];
  lang: Lang;
  onLang: (l: Lang) => void;
}) {
  return (
    <div className="space-y-6">
      <Panel title="Connect a client" bodyClassName="space-y-5 p-4">
        {ctx.tenant && ctx.project ? (
          <Connect key={`${ctx.tenant}/${ctx.project.id}`} client={client} tenant={ctx.tenant} project={ctx.project} home={ctx.tenant === who.home_tenant} />
        ) : (
          <p className="text-sm text-muted-foreground">Choose a tenant and project above to see the MCP address and client settings.</p>
        )}
      </Panel>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-lg font-semibold">Manage servers with the API</h2>
        <Segmented value={lang} options={[...LANGS]} onChange={onLang} label="Example language" />
      </div>
      {RECIPES.map((r) => (
        <Panel key={r.id} title={r.title} bodyClassName="space-y-6 p-4">
          <p className="max-w-[70ch] text-sm text-muted-foreground">{r.intro}</p>
          <ol className="space-y-6">
            {r.steps.map((s, i) => {
              const op = operations.find((o) => o.id === s.opId);
              if (!op) return null;
              return (
                <li key={s.opId} className="space-y-2">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm">
                    <span className="text-muted-foreground tabular-nums">{i + 1}.</span>
                    <a className="font-medium underline-offset-4 hover:underline" href={consoleHref.settings(tabOf(op), op.id)}>
                      {op.name}
                    </a>
                    <MethodLabel method={op.method} className="text-xs" />
                  </div>
                  <p className="max-w-[70ch] text-sm text-muted-foreground">
                    <Prose text={s.note} />
                  </p>
                  <CopyBlock code={snippet(lang, op, baseUrl, r.id === "set-up" ? SETUP_CONTEXT : s.fromEarlier ? {} : ctx, { body: s.body, query: s.query })} label={op.name} />
                </li>
              );
            })}
          </ol>
          {r.id === "get-notified" && (
            <div className="space-y-2">
              <h3 className="text-sm font-medium">Check the signature</h3>
              <p className="max-w-[70ch] text-sm text-muted-foreground">
                <Prose text="Anyone can send a request to your address, so check `X-Forge-Signature` before trusting one. `X-Forge-Event` names the event, and `Idempotency-Key` stays the same when a delivery is repeated. Answer with any 2xx status; otherwise it is sent again later." />
              </p>
              <CopyBlock code={lang === "python" ? VERIFY_WEBHOOK.python : VERIFY_WEBHOOK.js} label="signature check" />
            </div>
          )}
        </Panel>
      ))}
    </div>
  );
}

function Connect({ client, tenant, project, home }: { client: ConsoleClient; tenant: string; project: { id: string; slug: string }; home: boolean }) {
  const { data, error, reload } = useOp<{ project: string; url: string }[]>(client, `/tenants/${encodeURIComponent(tenant)}/mcp-endpoints`);
  if (error) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Skeleton className="h-24 w-full" aria-label="Loading" />;
  const found = data.find((e) => e.project === project.slug)?.url;
  const url = found && tenantEndpointUrl(found, tenant, project.slug, window.location);
  if (found && !url) return <ErrorBanner error="This project's MCP address isn't valid. Check the install's base domain." />;
  if (!url) return <p className="text-sm text-muted-foreground">This project has no MCP address yet.</p>;
  // Hosted servers are reached over HTTP; a client can't start one itself.
  const configs = buildSnippets(project.slug, url, { version: "", auth_required: true }, true).filter((s) => s.id.endsWith("-http"));
  const keys = home ? `${consoleHref.builder(tenant)}p/${encodeURIComponent(project.id)}/connect` : consoleHref.tenant(tenant);
  return (
    <>
      <McpAddress url={url} />
      <p className="max-w-[70ch] text-sm text-muted-foreground">
        Replace <code className="font-mono text-xs">&lt;your-access-key&gt;</code> with one of the project's keys.{" "}
        <a className="text-foreground underline underline-offset-4" href={keys}>
          Manage access keys
        </a>
      </p>
      <div className="grid gap-5 xl:grid-cols-2">
        {configs.map((s) => (
          <div key={s.id} className="min-w-0 space-y-2">
            <h3 className="text-sm font-medium">{s.title}</h3>
            <p className="text-sm text-muted-foreground">{s.id === "claude-http" ? "Run in your terminal." : s.hint}</p>
            <CopyBlock code={s.code} label={s.title} />
          </div>
        ))}
      </div>
    </>
  );
}
