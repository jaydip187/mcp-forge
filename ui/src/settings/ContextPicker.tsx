import { useEffect, useState } from "react";

import type { Whoami } from "@/api";
import { ErrorBanner } from "@/components/ErrorBanner";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { ConsoleClient } from "@/console/client";
import { errText } from "@/console/useOp";
import type { ApiContext } from "./examples";

interface Named {
  slug: string;
  name: string;
}
interface ProjectRow extends Named {
  id: string;
}

const NONE = "-";

/** Every tenant, however many pages they fill. */
async function allTenants(client: ConsoleClient): Promise<Named[]> {
  const out: Named[] = [];
  let after = "";
  for (;;) {
    const page = await client.get<{ items: Named[]; next: string | null }>(`/tenants?limit=100${after && `&after=${encodeURIComponent(after)}`}`);
    out.push(...page.items);
    if (!page.next || page.next === after) return out;
    after = page.next;
  }
}

/** Runs `load` whenever `key` changes and drops answers that come too late. */
function useLoad<T>(key: string | null, load: () => Promise<T>) {
  const [state, setState] = useState<{ key: string; data?: T; error?: string } | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (key === null) return;
    let live = true;
    load()
      .then((data) => live && setState({ key, data }))
      .catch((e: unknown) => live && setState({ key, error: errText(e) }));
    return () => {
      live = false;
    };
    // `load` reads only what `key` names.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, tick]);
  const now = state?.key === key ? state : null;
  return {
    data: now?.data,
    error: now?.error,
    retry: () => {
      setState(null);
      setTick((t) => t + 1);
    },
  };
}

/** Chooses whose names fill the addresses and examples below. It never changes data. */
export function ContextPicker({
  client,
  who,
  value,
  onChange,
}: {
  client: ConsoleClient;
  who: Whoami;
  value: ApiContext;
  onChange: (c: ApiContext) => void;
}) {
  const allowed = who.scopes.includes("tenants:read");
  const tenants = useLoad(allowed ? "tenants" : null, () => allTenants(client));
  const projects = useLoad(allowed && value.tenant ? value.tenant : null, () =>
    client.get<ProjectRow[]>(`/tenants/${encodeURIComponent(value.tenant!)}/projects`),
  );

  if (!allowed)
    return (
      <p className="text-sm text-muted-foreground">
        Addresses show placeholders such as <code className="font-mono text-xs">{"{tenant}"}</code>, because your account can't list tenants (
        <code className="font-mono text-xs">tenants:read</code>).
      </p>
    );

  const list = [...(who.home_tenant ? [{ slug: who.home_tenant, name: "My projects" }] : []), ...(tenants.data ?? [])];
  const error = tenants.error ?? projects.error;
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-end gap-x-4 gap-y-3">
        <div className="min-w-0 space-y-1.5">
          <Label htmlFor="ctx-tenant">Tenant in examples</Label>
          <Select value={value.tenant ?? NONE} onValueChange={(v) => onChange(v === NONE ? {} : { tenant: v })}>
            <SelectTrigger id="ctx-tenant" className="w-60 max-w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>{tenants.data || tenants.error ? "Not chosen" : "Loading…"}</SelectItem>
              {list.map((t) => (
                <SelectItem key={t.slug} value={t.slug}>
                  {t.name} <span className="font-mono text-xs text-muted-foreground">{t.slug}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="min-w-0 space-y-1.5">
          <Label htmlFor="ctx-project">Project in examples</Label>
          <Select
            value={value.project?.id ?? NONE}
            disabled={!value.tenant || !projects.data?.length}
            onValueChange={(v) => {
              const p = projects.data?.find((x) => x.id === v);
              onChange({ tenant: value.tenant, project: p && { id: p.id, slug: p.slug } });
            }}
          >
            <SelectTrigger id="ctx-project" className="w-60 max-w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NONE}>
                {!value.tenant ? "Choose a tenant first" : projects.data?.length === 0 ? "No projects yet" : projects.data || projects.error ? "Not chosen" : "Loading…"}
              </SelectItem>
              {projects.data?.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.name} <span className="font-mono text-xs text-muted-foreground">{p.slug}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </div>
      {error && <ErrorBanner error={error} onRetry={tenants.error ? tenants.retry : projects.retry} />}
    </div>
  );
}
