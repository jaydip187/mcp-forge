import { useEffect, useState } from "react";
import { ChevronRightIcon, PlusIcon, ServerIcon } from "lucide-react";

import { api, ApiError } from "@/api";
import { ErrorBanner } from "@/components/ErrorBanner";
import { EmptyState } from "@/components/EmptyState";
import { PageHeader } from "@/components/PageHeader";
import { filterProjects, SidebarSearch } from "@/components/SidebarSearch";
import { StepDialog } from "@/components/StepDialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { usePermissions } from "@/lib/permissions";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { fieldError, useProjects } from "@/lib/projects";
import { href, navigate } from "@/lib/router";
import { slugify } from "@/lib/template";

function newProjectRequested() {
  return new URLSearchParams(window.location.hash.split("?")[1]).has("new");
}

export function Home() {
  const { isAdmin, operator } = usePermissions();
  const { projects, error, reload } = useProjects();
  const [creating, setCreating] = useState(false);
  const [query, setQuery] = useState("");
  const visible = projects && filterProjects(projects, query);

  // The sidebar's New project link (#/?new) opens the form, even from this page.
  useEffect(() => {
    const check = () => setCreating(newProjectRequested());
    check();
    window.addEventListener("hashchange", check);
    return () => window.removeEventListener("hashchange", check);
  }, []);
  function close() {
    setCreating(false);
    if (newProjectRequested()) navigate(href.home());
  }

  return (
    <div className="space-y-8">
      <PageHeader
        title={operator ? "All projects" : "Projects"}
        description="A project is one MCP server: a set of tools that agents reach at a single URL."
        actions={
          isAdmin && (
            <Button onClick={() => setCreating(true)}>
              <PlusIcon /> New project
            </Button>
          )
        }
      />

      {error && (
        <ErrorBanner error={error} />
      )}

      <section aria-labelledby="list-heading" className="min-w-0 space-y-3">
        <h2 id="list-heading" className="sr-only">
          All projects
        </h2>
        {operator && (
          <div className="max-w-sm">
            <SidebarSearch value={query} onChange={setQuery} />
          </div>
        )}
        {visible === null ? (
          <Skeleton className="h-40 w-full rounded-lg" />
        ) : visible.length > 0 ? (
          <ul className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,17rem),1fr))] gap-4">
            {visible.map((p) => (
              <li key={p.id} className="min-w-0">
                <a
                  href={href.project(p.id)}
                  className="group flex h-full min-w-0 flex-col overflow-hidden rounded-xl border border-input bg-card outline-none transition-colors hover:border-brand/60 focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <div className="flex min-w-0 items-center gap-3 px-4 pt-4">
                    <span aria-hidden="true" className="grid size-9 shrink-0 place-items-center rounded-lg bg-brand-tint text-brand">
                      <ServerIcon className="size-4.5 motion-safe:transition-transform motion-safe:group-hover:scale-110" />
                    </span>
                    <span className="min-w-0 flex-1 wrap-anywhere font-semibold">{p.name}</span>
                    <ChevronRightIcon className="size-4 shrink-0 text-brand" />
                  </div>
                  <span className="my-4 block truncate px-4 font-mono text-xs text-muted-foreground">/mcp/{p.slug}</span>
                  <span className="mt-auto block border-t bg-muted/50 px-4 py-2 text-xs text-muted-foreground">
                    Created {new Date(p.created_at).toLocaleDateString()}
                  </span>
                </a>
              </li>
            ))}
          </ul>
        ) : projects?.length ? (
          <p role="status" className="text-sm text-muted-foreground">No project matches “{query.trim()}”.</p>
        ) : (
          <EmptyState
            icon={ServerIcon}
            title="Create your first project"
            description="Each project gets its own MCP URL. Add HTTP or SQL tools to it, test them here, then connect an agent."
          />
        )}
      </section>

      {!isAdmin && (
        <p className="text-sm text-muted-foreground">Projects you've been given access to are listed here. Ask an admin for more.</p>
      )}
      {isAdmin && creating && <CreateProject onClose={close} onCreated={reload} />}
    </div>
  );
}

function CreateProject({ onClose, onCreated }: { onClose: () => void; onCreated: () => Promise<void> }) {
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [err, setErr] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);

  async function submit() {
    setBusy(true);
    try {
      const p = await api.createProject({ name, slug: slug.trim() || undefined });
      await onCreated();
      navigate(href.project(p.id));
    } catch (e) {
      setErr(e);
    } finally {
      setBusy(false);
    }
  }

  const slugPreview = slug.trim() || slugify(name);
  return (
    <StepDialog
      title="New project"
      description="A project is one MCP server. The slug becomes part of its URL."
      steps={[
        {
          title: "Project",
          fields: ["name", "slug"],
          content: (
            <>
              <div className="grid gap-1.5">
                <Label htmlFor="p-name">Name</Label>
                <Input id="p-name" value={name} onChange={(e) => setName(e.target.value)} placeholder="GitHub" required aria-invalid={!!fieldError(err, "name")} />
                {fieldError(err, "name") && <p className="text-xs text-destructive">{fieldError(err, "name")}</p>}
              </div>
              <div className="grid gap-1.5">
                <Label htmlFor="p-slug">Slug (optional)</Label>
                <Input id="p-slug" value={slug} onChange={(e) => setSlug(e.target.value)} placeholder={slugify(name) || "github"} className="font-mono" aria-invalid={!!fieldError(err, "slug")} />
                {fieldError(err, "slug") ? (
                  <p className="text-xs text-destructive">{fieldError(err, "slug")}</p>
                ) : (
                  slugPreview && <p className="font-mono text-xs text-muted-foreground">/mcp/{slugPreview}</p>
                )}
              </div>
            </>
          ),
        },
      ]}
      errorFields={err instanceof ApiError ? err.fields.map((f) => f.field) : []}
      banner={
        err instanceof ApiError &&
        err.fields.length === 0 && (
          <Alert variant="destructive">
            <AlertDescription>{err.message}</AlertDescription>
          </Alert>
        )
      }
      submitLabel="Create project"
      busy={busy || !name.trim()}
      onSubmit={submit}
      onClose={onClose}
    />
  );
}
