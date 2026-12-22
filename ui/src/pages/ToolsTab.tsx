import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronDownIcon, DatabaseIcon, FileJsonIcon, GlobeIcon, LayersIcon, WaypointsIcon, WorkflowIcon, KeyRoundIcon, PlusIcon, SearchIcon, ShieldCheckIcon, WrenchIcon } from "lucide-react";
import { toast } from "sonner";

import { api, ApiError, operator } from "@/api";
import { ErrorBanner } from "@/components/ErrorBanner";
import { EmptyState } from "@/components/EmptyState";
import { Segmented } from "@/components/Segmented";
import { SourceCards } from "@/components/SourceCards";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { RequestLine } from "@/components/RequestLine";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { useCanEditDefinitions, useCanWrite } from "@/lib/permissions";
import { href } from "@/lib/router";
import { looksLikeWrite } from "@/lib/sqlForm";
import { filterTools, toolCounts, type ToolFilter } from "@/lib/toolFilter";
import { HIDDEN_LABEL, hiddenReason } from "@/lib/visibility";
import { nosqlWrites, type ManagedProject, type ProjectSettings, type Tool } from "@/types";

/** A project linked to a shared one: its tools take the tenant's overrides only. */
export interface LinkedTools {
  tenant: string;
  slug: string;
  managed: ManagedProject;
  onChanged: () => Promise<void>;
}

export function ToolsTab({ projectId, settings, linked }: { projectId: string; settings: ProjectSettings; linked?: LinkedTools }) {
  const canWrite = useCanWrite(projectId);
  const canEdit = useCanEditDefinitions(projectId);
  const held = (t: Tool) => (linked && t.source.type === "template" ? (linked.managed.tools[t.source.key]?.setup_enabled ?? null) : null);
  const [tools, setTools] = useState<Tool[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [connections, setConnections] = useState<Map<string, string>>(new Map());
  const [filter, setFilter] = useState<ToolFilter>("all");
  const [query, setQuery] = useState("");
  const shown = useMemo(() => (tools ? filterTools(tools, settings, filter, query) : []), [tools, settings, filter, query]);
  const counts = useMemo(() => (tools ? toolCounts(tools, settings) : null), [tools, settings]);

  const load = useCallback(async () => {
    try {
      const [ts, cs] = await Promise.all([api.listTools(projectId), api.listConnections(projectId)]);
      setTools(ts);
      setConnections(new Map(cs.map((c) => [c.id, c.name])));
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    }
  }, [projectId]);
  useEffect(() => {
    void load();
  }, [load]);

  async function setEnabled(t: Tool, enabled: boolean) {
    if (linked) {
      try {
        await operator.overrideTool(linked.tenant, linked.slug, t.name, { enabled });
        toast.success(
          held(t) !== null
            ? `${t.name} will be ${enabled ? "visible" : "hidden"} once its secret is set`
            : enabled
              ? `${t.name} is now visible to agents`
              : `${t.name} is now hidden from agents`,
        );
        await Promise.all([load(), linked.onChanged()]);
      } catch (e) {
        toast.error(e instanceof Error ? e.message : String(e));
      }
      return;
    }
    setTools((ts) => ts?.map((x) => (x.id === t.id ? { ...x, enabled } : x)) ?? null);
    try {
      await api.updateTool(projectId, t.id, {
        name: t.name,
        description: t.description,
        kind: t.kind,
        enabled,
        tags: t.tags,
        response_shape: t.response_shape,
        require_approval: t.require_approval,
      });
      toast.success(enabled ? `${t.name} is now visible to agents` : `${t.name} is now hidden from agents`);
    } catch (e) {
      toast.error(e instanceof ApiError ? e.message : String(e));
      void load();
    }
  }

  if (error)
    return (
      <ErrorBanner error={error} />
    );
  if (!tools) return <ToolsSkeleton />;

  return (
    <div className="space-y-4">
      {tools.length > 0 && (
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-2 @min-[40rem]/workspace:flex-row @min-[40rem]/workspace:items-center">
          <Segmented
            label="Show tools"
            value={filter}
            onChange={setFilter}
            className="max-w-full overflow-x-auto"
            options={[
              { value: "all", label: "All", count: counts?.all },
              { value: "visible", label: "Visible", count: counts?.visible },
              { value: "hidden", label: "Hidden", count: counts?.hidden },
              { value: "approval", label: "Needs approval", count: counts?.approval },
            ]}
          />
          <label className="relative block @min-[40rem]/workspace:w-56">
            <SearchIcon className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-faint" aria-hidden="true" />
            <Input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search tools" aria-label="Search tools" className="h-8 pl-8" />
          </label>
        </div>
        {canEdit && (
        <div className="flex shrink-0 gap-2">
          <Button asChild variant="outline">
            <a href={href.import(projectId)}>
              <FileJsonIcon /> Import
            </a>
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button>
                <PlusIcon /> New tool <ChevronDownIcon />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="min-w-60">
              <DropdownMenuItem asChild>
                <a href={href.tool(projectId, null)}>
                  <GlobeIcon /> HTTP request
                </a>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <a href={href.tool(projectId, null, "graphql")}>
                  <WaypointsIcon /> GraphQL query or mutation
                </a>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <a href={href.tool(projectId, null, "sql")}>
                  <DatabaseIcon /> SQL query
                </a>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <a href={href.tool(projectId, null, "nosql")}>
                  <LayersIcon /> NoSQL operation
                </a>
              </DropdownMenuItem>
              <DropdownMenuItem asChild>
                <a href={href.tool(projectId, null, "chain")}>
                  <WorkflowIcon /> Chain of tools
                </a>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        )}
      </div>
      )}

      {tools.length === 0 ? (
        <EmptyState
          icon={WrenchIcon}
          title="Describe an HTTP request, a GraphQL query or a SQL query, and agents can call it"
          description={
            linked
              ? "The shared project's published version has no tools."
              : canEdit
              ? "Say which parts the agent fills in, and test it right here before any agent sees it."
              : "Someone with write access to this project adds them."
          }
        >
          {canEdit && (
            <div className="mt-2 w-full max-w-2xl">
              <SourceCards
                cards={[
                  { href: href.tool(projectId, null), title: "Create the first tool", description: "Describe one HTTP request by hand.", icon: GlobeIcon },
                  { href: href.import(projectId), title: "Import from a spec", description: "OpenAPI, Postman, HAR or curl.", icon: FileJsonIcon },
                  { href: href.tool(projectId, null, "sql"), title: "Add a SQL query", description: "Read-only by default, with guards.", icon: DatabaseIcon },
                  { href: href.tool(projectId, null, "graphql"), title: "Add a GraphQL query", description: "A query or mutation on any endpoint.", icon: WaypointsIcon },
                ]}
              />
            </div>
          )}
        </EmptyState>
      ) : (
        <div className="overflow-hidden rounded-xl border border-input bg-card">
          <div className="hidden grid-cols-[minmax(0,1fr)_4rem] gap-4 border-b bg-sidebar px-4 py-2 text-xs font-medium text-muted-foreground sm:grid" aria-hidden="true">
            <span>Tool</span>
            <span className="text-center">Visible</span>
          </div>
          {shown.length === 0 && (
            <p className="px-4 py-10 text-center text-sm text-muted-foreground">
              No tools match{query.trim() ? ` “${query.trim()}”` : " this filter"}.{" "}
              <button type="button" className="text-brand underline-offset-4 hover:underline" onClick={() => { setFilter("all"); setQuery(""); }}>
                Show all tools
              </button>
            </p>
          )}
        <ul className="divide-y">
          {shown.map((t) => (
            <li key={t.id} className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-4 sm:grid-cols-[minmax(0,1fr)_4rem] px-4 py-3 transition-colors hover:bg-accent/50">
              <a href={href.tool(projectId, t.id)} className="group min-w-0 rounded-sm outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-medium group-hover:underline">{t.name}</span>
                  {((t.kind.type === "sql" && t.kind.mode.type === "query" && looksLikeWrite(t.kind.mode.sql)) ||
                    (t.kind.type === "graphql" && t.kind.operation === "mutation") ||
                    (t.kind.type === "nosql" && nosqlWrites(t.kind.operation))) && (
                    <Badge variant="destructive">writes</Badge>
                  )}
                  {t.require_approval && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Badge variant="warning">
                          <ShieldCheckIcon aria-hidden="true" /> Approval
                        </Badge>
                      </TooltipTrigger>
                      <TooltipContent>Agent calls wait for a person's approval</TooltipContent>
                    </Tooltip>
                  )}
                  {linked && t.overrides.fields.length > 0 && <Badge variant="outline">{t.overrides.fields.length === 1 ? "1 override" : `${t.overrides.fields.length} overrides`}</Badge>}
                  {held(t) !== null && <Badge variant="warning">Needs a secret</Badge>}
                  {(t.kind.type === "http" || t.kind.type === "graphql") && t.kind.auth_ref && (
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <KeyRoundIcon className="size-3.5 text-muted-foreground" aria-label="Uses an auth config" />
                      </TooltipTrigger>
                      <TooltipContent>Uses an auth config</TooltipContent>
                    </Tooltip>
                  )}
                </div>
                {t.kind.type === "http" ? (
                  <RequestLine method={t.kind.method} baseUrl={t.kind.base_url} path={t.kind.path_template} size="sm" showBase={false} className="mt-0.5" />
                ) : t.kind.type === "chain" ? (
                  <p className="mt-0.5 flex min-w-0 items-center gap-2 font-mono text-xs text-muted-foreground">
                    <span className="shrink-0 rounded-[4px] bg-m-other/12 px-1.5 py-px text-[0.85em] font-semibold text-foreground">Chain</span>
                    <span className="truncate">{t.kind.steps.map((s) => s.tool).join(" → ")}</span>
                  </p>
                ) : t.kind.type === "nosql" ? (
                  <NosqlLine operation={t.kind.operation} target={t.kind.target} connection={connections.get(t.kind.connection_id)} />
                ) : t.kind.type === "graphql" ? (
                  <GraphqlLine operation={t.kind.operation} name={t.kind.operation_name} endpoint={t.kind.endpoint} />
                ) : (
                  <SqlLine
                    sql={t.kind.mode.type === "query" ? t.kind.mode.sql : t.kind.mode.type}
                    connection={connections.get(t.kind.connection_id)}
                  />
                )}
                {t.description && <p className="mt-1 line-clamp-1 text-sm text-muted-foreground">{t.description}</p>}
                {(() => {
                  const why = hiddenReason(t, settings);
                  return why && why !== "disabled" ? (
                    <p className="mt-1 text-xs text-warning">{HIDDEN_LABEL[why]}</p>
                  ) : null;
                })()}
              </a>
              <Switch
                className="justify-self-center"
                checked={held(t) ?? t.enabled}
                onCheckedChange={(v) => void setEnabled(t, v)}
                disabled={!canWrite}
                aria-label={`${t.name} visible to agents`}
              />
            </li>
          ))}
        </ul>
        </div>
      )}
    </div>
  );
}

/** Placeholder rows in the shape of the real list. */
function ToolsSkeleton() {
  return (
    <div className="space-y-4" aria-busy="true" aria-label="Loading tools">
      <Skeleton className="h-8 w-80 max-w-full" />
      <div className="divide-y overflow-hidden rounded-lg border border-input">
        {Array.from({ length: 5 }, (_, i) => (
          <div key={i} className="flex items-center gap-4 px-4 py-3.5">
            <div className="flex-1 space-y-2">
              <Skeleton className="h-3.5 w-40" />
              <Skeleton className="h-3 w-64 max-w-full" />
            </div>
            <Skeleton className="h-5 w-9 rounded-full" />
          </div>
        ))}
      </div>
    </div>
  );
}

/** One-line summary of a SQL tool: connection and the start of the query. */
function SqlLine({ sql, connection }: { sql: string; connection: string | undefined }) {
  const oneLine = sql.replace(/\s+/g, " ").trim();
  return (
    <p className="mt-0.5 flex min-w-0 items-center gap-2 font-mono text-xs text-muted-foreground">
      <span className="shrink-0 rounded-[4px] bg-m-other/12 px-1.5 py-px text-[0.85em] font-semibold text-foreground">SQL</span>
      {connection && <span className="shrink-0">{connection}</span>}
      <span className="truncate">{oneLine}</span>
    </p>
  );
}

/** One-line summary of a GraphQL tool: operation, name and endpoint host. */
function GraphqlLine({ operation, name, endpoint }: { operation: string; name: string | null; endpoint: string }) {
  let host = endpoint;
  try {
    host = new URL(endpoint).host;
  } catch {
    // Shown as typed.
  }
  return (
    <p className="mt-0.5 flex min-w-0 items-center gap-2 font-mono text-xs text-muted-foreground">
      <span className="shrink-0 rounded-[4px] bg-m-other/12 px-1.5 py-px text-[0.85em] font-semibold text-foreground">GraphQL</span>
      <span className="shrink-0">{operation}</span>
      <span className="truncate">{[name, host].filter(Boolean).join(" · ")}</span>
    </p>
  );
}

/** One-line summary of a NoSQL tool: connection, operation and target. */
function NosqlLine({ operation, target, connection }: { operation: string; target: string; connection: string | undefined }) {
  return (
    <p className="mt-0.5 flex min-w-0 items-center gap-2 font-mono text-xs text-muted-foreground">
      <span className="shrink-0 rounded-[4px] bg-m-other/12 px-1.5 py-px text-[0.85em] font-semibold text-foreground">NoSQL</span>
      {connection && <span className="shrink-0">{connection}</span>}
      <span className="truncate">{target ? `${operation} ${target}` : operation}</span>
    </p>
  );
}
