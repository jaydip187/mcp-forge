import { useCallback, useEffect, useState, type ReactNode } from "react";
import { toast } from "sonner";

import { api, operator } from "@/api";
import { overridePatch, type OverrideValues } from "@/console/shared";
import { errText } from "@/console/useOp";
import { NotFoundPage } from "@/components/NotFoundPage";
import { PageHeader } from "@/components/PageHeader";
import { LoadFailed } from "@/components/StatePage";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { useMissingBuilderPage, useRememberPage } from "@/lib/missingPage";
import { useCanWrite, WriteGuard } from "@/lib/permissions";
import { href } from "@/lib/router";
import { splitTags } from "@/lib/toolForm";
import { TestConsole } from "@/pages/TestConsole";
import type { ManagedTool, Project, Tool } from "@/types";

type Key = keyof OverrideValues;

/** The tenant's current values; `enabled` is its choice even while a missing secret keeps the tool off. */
function valuesOf(tool: Tool, meta: ManagedTool): OverrideValues {
  return {
    enabled: meta.setup_enabled ?? tool.enabled,
    description: tool.description,
    tags: tool.tags,
    response_shape: tool.response_shape,
    require_approval: tool.require_approval,
  };
}

const show = (v: OverrideValues[Key]) =>
  typeof v === "boolean" ? (v ? "On" : "Off") : Array.isArray(v) ? v.join(", ") || "None" : v || "None";

/** Loads the project first: a linked one's tools take overrides only, any other opens `editor`. */
export function ToolPage({ projectId, toolId, tenant, editor }: { projectId: string; toolId: string; tenant: string; editor: ReactNode }) {
  const [project, setProject] = useState<Project | null>(null);
  const [error, setError] = useState<unknown>(null);
  const load = useCallback(() => api.getProject(projectId).then(setProject, setError), [projectId]);
  useEffect(() => {
    void load();
  }, [load]);
  if (useMissingBuilderPage(error)) return <NotFoundPage />;
  if (error) return <LoadFailed error={error} what="project" back={{ href: href.home(), label: "All projects" }} />;
  if (!project) return <Skeleton className="h-64 w-full" />;
  if (!project.managed) return editor;
  return <LinkedTool project={project} toolId={toolId} tenant={tenant} onChanged={load} />;
}

function LinkedTool({ project, toolId, tenant, onChanged }: { project: Project; toolId: string; tenant: string; onChanged: () => Promise<void> }) {
  const canWrite = useCanWrite(project.id);
  const [tool, setTool] = useState<Tool | null>(null);
  const [draft, setDraft] = useState<OverrideValues | null>(null);
  const [tags, setTags] = useState("");
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const meta = Object.values(project.managed?.tools ?? {}).find((t) => t.tool_id === toolId);

  const load = useCallback(() => api.getTool(project.id, toolId).then(setTool, setError), [project.id, toolId]);
  useEffect(() => {
    void load();
  }, [load]);
  // The form follows what is saved.
  useEffect(() => {
    if (!tool || !meta) return;
    const now = valuesOf(tool, meta);
    setDraft(now);
    setTags(now.tags.join(", "));
  }, [tool, meta]);

  useRememberPage(!!tool && !error);
  if (useMissingBuilderPage(error)) return <NotFoundPage />;
  if (error || (tool && !meta))
    return <LoadFailed error={error ?? new Error("This tool isn't part of the published version.")} what="tool" back={{ href: href.project(project.id), label: "Back to tools" }} />;
  if (!tool || !meta || !draft) return <Skeleton className="h-64 w-full" />;

  const patch = overridePatch(valuesOf(tool, meta), { ...draft, tags: splitTags(tags) });
  const dirty = Object.keys(patch).length > 0;
  const set = (p: Partial<OverrideValues>) => setDraft({ ...draft, ...p });

  async function run(work: () => Promise<unknown>, done: string) {
    setBusy(true);
    try {
      await work();
      await Promise.all([load(), onChanged()]);
      toast.success(done);
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setBusy(false);
    }
  }

  const row = (key: Key, label: string, control: ReactNode) => {
    const local = tool.overrides.fields.includes(key);
    const allowed = meta.overridable.includes(key);
    return (
      <div className="space-y-2 border-b py-4 last:border-b-0">
        <div className="flex min-h-7 flex-wrap items-center gap-2">
          <Label htmlFor={`lt-${key}`}>{label}</Label>
          <Badge variant={local ? "warning" : "outline"}>{local ? "Set here" : "Inherited"}</Badge>
          {local && canWrite && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="ml-auto"
              disabled={busy}
              onClick={() => void run(() => api.resetOverrides(project.id, tool.id, [key]), `${label} follows the shared project again`)}
            >
              Reset
            </Button>
          )}
        </div>
        <fieldset disabled={!allowed} className="contents">
          {control}
        </fieldset>
        {local && <p className="text-xs break-words text-muted-foreground">Shared value: {show(meta.inherited[key])}</p>}
        {!allowed && <p className="text-xs text-muted-foreground">Set by the shared project.</p>}
      </div>
    );
  };

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: href.project(project.id), label: "Tools" }}
        title={<span className="font-mono">{tool.name}</span>}
        description="From a shared project. Change what this tenant may have its own value for; edit everything else in the source project and publish it."
      />
      {meta.setup_enabled !== null && (
        <Alert>
          <AlertDescription>Off until this tenant sets the secret it needs. The choice below applies once it is set.</AlertDescription>
        </Alert>
      )}
      <WriteGuard projectId={project.id}>
        <div className="grid items-start gap-6 @min-[58rem]/workspace:grid-cols-[minmax(0,1fr)_minmax(18rem,32%)]">
          <form
            className="min-w-0"
            onSubmit={(e) => {
              e.preventDefault();
              void run(() => operator.overrideTool(tenant, project.slug, tool.name, patch), "Saved for this tenant");
            }}
          >
            {row("enabled", "Visible to agents", <Switch id="lt-enabled" checked={draft.enabled} onCheckedChange={(v) => set({ enabled: v })} />)}
            {row("description", "Description", <Textarea id="lt-description" rows={4} value={draft.description} onChange={(e) => set({ description: e.target.value })} />)}
            {row("tags", "Tags", <Input id="lt-tags" value={tags} onChange={(e) => setTags(e.target.value)} placeholder="Comma-separated" />)}
            {row(
              "response_shape",
              "Response shape",
              <Input id="lt-response_shape" className="font-mono" value={draft.response_shape ?? ""} onChange={(e) => set({ response_shape: e.target.value || null })} placeholder="The whole response" />,
            )}
            {row("require_approval", "Require approval", <Switch id="lt-require_approval" checked={draft.require_approval} onCheckedChange={(v) => set({ require_approval: v })} />)}
            <div className="flex flex-wrap items-center gap-3 pt-4">
              <Button type="submit" disabled={busy || !dirty}>
                Save for this tenant
              </Button>
              {dirty && <span className="text-sm text-muted-foreground">Unsaved changes</span>}
              {tool.overrides.fields.length > 0 && (
                <Button
                  type="button"
                  variant="outline"
                  className="ml-auto"
                  disabled={busy}
                  onClick={() => void run(() => api.resetOverrides(project.id, tool.id), "This tool follows the shared project again")}
                >
                  Reset all
                </Button>
              )}
            </div>
          </form>
          <aside className="min-w-0">
            <TestConsole projectId={project.id} toolId={tool.id} version={tool.updated_at} dirty={dirty} />
          </aside>
        </div>
      </WriteGuard>
    </div>
  );
}
