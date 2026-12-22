import { useMemo, useState } from "react";

import type { Whoami } from "@/api";
import { ErrorBanner } from "@/components/ErrorBanner";
import { PageHeader } from "@/components/PageHeader";
import { Skeleton } from "@/components/ui/skeleton";
import type { ConsoleClient } from "@/console/client";
import { useOp } from "@/console/useOp";
import { consoleHref, SETTINGS_TABS, type SettingsTab } from "@/lib/nav";
import { cn } from "@/lib/utils";
import { ApiReference } from "./ApiReference";
import { ContextPicker } from "./ContextPicker";
import type { ApiContext, Lang } from "./examples";
import { McpServers } from "./McpServers";
import { Overview } from "./Overview";
import { parseSpec } from "./spec";
import { Tokens } from "./Tokens";

/** The developer hub: operator API tokens, endpoint reference and MCP server guides. */
export function SettingsPage({ client, who, tab, op }: { client: ConsoleClient; who: Whoami; tab: SettingsTab; op?: string }) {
  // Both stay while moving between the tabs.
  const [ctx, setCtx] = useState<ApiContext>({});
  const [lang, setLang] = useState<Lang>("curl");
  const { data, error, reload } = useOp<unknown>(client, "/openapi.json");
  const { spec, broken } = useMemo(() => {
    try {
      return { spec: data ? parseSpec(data) : null, broken: null };
    } catch (e) {
      return { spec: null, broken: e };
    }
  }, [data]);

  return (
    <div className="space-y-6">
      <PageHeader title="Settings" description="Connect your own systems to mcp-forge: API tokens, every endpoint with examples, and guides for running MCP servers." />
      <nav aria-label="Settings sections" className="-mx-4 overflow-x-auto overflow-y-hidden border-b px-4 sm:mx-0 sm:px-0">
        <ul className="flex gap-1">
          {SETTINGS_TABS.map((s) => (
            <li key={s.tab}>
              <a
                href={consoleHref.settings(s.tab)}
                aria-current={s.tab === tab ? "page" : undefined}
                className={cn(
                  "relative inline-flex h-10 items-center rounded-t-md px-3 text-sm font-medium whitespace-nowrap outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                  s.tab === tab
                    ? "text-foreground after:absolute after:inset-x-2 after:bottom-0 after:h-0.5 after:rounded-full after:bg-primary"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {s.label}
              </a>
            </li>
          ))}
        </ul>
      </nav>
      {tab === "tokens" && <Tokens client={client} who={who} />}
      {tab !== "tokens" && !spec && (error || broken ? <ErrorBanner error={error ?? broken} onRetry={reload} /> : <Skeleton className="h-64 w-full" aria-label="Loading" />)}
      {spec && tab === "overview" && <Overview doc={data} {...spec} who={who} lang={lang} onLang={setLang} />}
      {spec && tab !== "overview" && tab !== "tokens" && (
        <>
          <ContextPicker client={client} who={who} value={ctx} onChange={setCtx} />
          {tab === "mcp-servers" ? (
            <McpServers client={client} who={who} ctx={ctx} {...spec} lang={lang} onLang={setLang} />
          ) : (
            <ApiReference key={tab} tab={tab} op={op} {...spec} ctx={ctx} who={who} lang={lang} onLang={setLang} />
          )}
        </>
      )}
    </div>
  );
}
