import type { Whoami } from "@/api";
import { PageHeader } from "@/components/PageHeader";
import type { ConsoleClient } from "@/console/client";
import { consoleHref, SETTINGS_TABS, type SettingsTab } from "@/lib/nav";
import { cn } from "@/lib/utils";
import { Tokens } from "./Tokens";

/** The developer hub: operator API tokens, endpoint reference and MCP server guides. */
export function SettingsPage({ client, who, tab }: { client: ConsoleClient; who: Whoami; tab: SettingsTab; op?: string }) {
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
    </div>
  );
}
