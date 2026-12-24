import { useCallback, useEffect, useState, type ReactNode } from "react";
import { EyeIcon, LinkIcon } from "lucide-react";

import { api } from "@/api";
import { NotFoundPage } from "@/components/NotFoundPage";
import { useMissingBuilderPage, useRememberPage } from "@/lib/missingPage";
import { ProjectShare } from "@/console/ProjectShare";
import { ProjectUserCheck, UserCheckWarning } from "@/console/ProjectUserCheck";
import { SharedProject } from "@/console/SharedProject";
import { useOp } from "@/console/useOp";
import { checkPath, client, needsUserCheck, type ProjectCheck } from "@/console/userCheck";
import { McpAddress } from "@/components/McpAddress";
import { PageHeader } from "@/components/PageHeader";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { LoadFailed } from "@/components/StatePage";
import { Skeleton } from "@/components/ui/skeleton";
import { href, type ProjectTab } from "@/lib/router";
import { LinkedProject, useCanWrite, usePermissions, WriteGuard } from "@/lib/permissions";
import { cn } from "@/lib/utils";
import { AuditTab } from "@/pages/AuditTab";
import { CallsTab } from "@/pages/CallsTab";
import { AuthTab } from "@/pages/AuthTab";
import { ConnectTab, mcpUrl, useTenantEndpoint } from "@/pages/ConnectTab";
import { ContextTab } from "@/pages/ContextTab";
import { QualityTab } from "@/pages/QualityTab";
import { DatabasesTab } from "@/pages/DatabasesTab";
import { SettingsTab } from "@/pages/SettingsTab";
import { SpecsTab } from "@/pages/SpecsTab";
import { ToolsTab } from "@/pages/ToolsTab";
import type { Project, ServerInfo } from "@/types";

const SECTIONS: { tab: ProjectTab; label: string }[] = [
  { tab: "tools", label: "Tools" },
  { tab: "specs", label: "Specs" },
  { tab: "auth", label: "Auth" },
  { tab: "databases", label: "Databases" },
  { tab: "context", label: "Context" },
  { tab: "quality", label: "Quality" },
  { tab: "calls", label: "Calls" },
  { tab: "audit", label: "Audit log" },
  { tab: "connect", label: "Connect" },
  { tab: "settings", label: "Settings" },
];

/** Imports replace the tab, while new-tool dialogs open over it. Both need a valid project. */
export function ProjectPage({ projectId, tab, info, children }: { projectId: string; tab?: ProjectTab; info: ServerInfo; children?: ReactNode }) {
  const canWrite = useCanWrite(projectId);
  // Operator mode: only home projects can be shared with tenants.
  const { who } = usePermissions();
  const home = who?.home_tenant;
  const isHome = !!home && info.tenant?.slug === home;
  const shares = isHome && !!who?.scopes.includes("tenants:read");
  const check = useOp<ProjectCheck>(client, shares ? checkPath(projectId) : null);
  const [project, setProject] = useState<Project | null>(null);
  const [error, setError] = useState<unknown>(null);

  const load = useCallback(async () => {
    try {
      setProject(await api.getProject(projectId));
    } catch (e) {
      setError(e);
    }
  }, [projectId]);
  useEffect(() => {
    void load();
  }, [load]);

  // Saves answer without the link details; keep the ones loaded.
  const saved = (p: Project) => setProject((now) => ({ ...p, managed: p.managed ?? now?.managed }));

  useRememberPage(!!project && !error);
  if (useMissingBuilderPage(error)) return <NotFoundPage />;
  if (error)
    return (
      <LoadFailed
        error={error}
        what="project"
        back={{ href: href.home(), label: "All projects" }}
        onRetry={() => {
          setError(null);
          void load();
        }}
      />
    );
  if (!project)
    return (
      <div className="space-y-6">
        <Skeleton className="h-8 w-56" />
        <Skeleton className="h-12 w-full max-w-2xl rounded-lg" />
        <Skeleton className="h-40 w-full rounded-lg" />
      </div>
    );

  const managed = project.managed;
  const notice = managed && (
    <Alert>
      <LinkIcon />
      <AlertTitle>Linked to a shared project, version {managed.version}</AlertTitle>
      <AlertDescription>
        <p>
          Tools, auth, databases, resources and prompts come from{" "}
          {home ? (
            <a className="underline underline-offset-4" href={`#/t/${encodeURIComponent(home)}/p/${encodeURIComponent(managed.source_id)}`}>
              the source project
            </a>
          ) : (
            "the source project"
          )}
          . Open a tool to give this tenant its own values.
        </p>
      </AlertDescription>
    </Alert>
  );
  // Imports and new tools belong in the source project.
  if (!tab)
    return managed ? (
      <div className="space-y-6">
        <PageHeader title={project.name} back={{ href: href.project(project.id), label: "Tools" }} />
        {notice}
      </div>
    ) : (
      children
    );
  return (
    <LinkedProject linked={!!managed}>
    <div className="space-y-6">
      <PageHeader
        title={project.name}
        back={who ? { href: href.home(), label: "All projects" } : undefined}
        description="Agents connect to every visible tool in this project at one URL."
      >
        {canWrite && home && isHome && (
          <ProjectShare home={home} project={project} canTemplates={!!who?.scopes.includes("templates:write")} />
        )}
        <div className="max-w-2xl">
          {info.tenant ? (
            <TenantAddress tenant={info.tenant.slug} slug={project.slug} />
          ) : (
            <McpAddress url={mcpUrl(project.slug)} />
          )}
        </div>
      </PageHeader>

      {needsUserCheck(check.data) && <UserCheckWarning projectId={project.id} />}
      {shares && (
        <SharedProject
          key={tab}
          projectId={project.id}
          canPublish={canWrite && !!who?.scopes.includes("templates:write")}
          canRetry={!!who?.scopes.includes("projects:write")}
        />
      )}
      {notice}

      <nav aria-label="Project sections" className="-mx-4 overflow-x-auto overflow-y-hidden border-b px-4 sm:mx-0 sm:px-0">
        <ul className="flex gap-1">
          {SECTIONS.map((s) => {
            const active = s.tab === tab;
            return (
              <li key={s.tab}>
                <a
                  href={href.project(project.id, s.tab)}
                  aria-current={active ? "page" : undefined}
                  className={cn(
                    "relative inline-flex h-10 items-center rounded-t-md px-3 text-sm font-medium whitespace-nowrap outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                    active
                      ? "text-foreground after:absolute after:inset-x-2 after:bottom-0 after:h-0.5 after:rounded-full after:bg-primary"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {s.label}
                </a>
              </li>
            );
          })}
        </ul>
      </nav>

      {!canWrite && (
        <Alert>
          <EyeIcon />
          <AlertTitle>You can view this project</AlertTitle>
          <AlertDescription>Changing it, or running tools in the test console, needs write access. Ask an admin.</AlertDescription>
        </Alert>
      )}

      <div>
        {/* Calls, the audit log and Connect stay interactive (filters, copy); the rest is read-only without write. */}
        <WriteGuard projectId={project.id}>
          {tab === "tools" && (
            <ToolsTab
              projectId={project.id}
              settings={project.settings}
              linked={managed && info.tenant ? { tenant: info.tenant.slug, slug: project.slug, managed, onChanged: load } : undefined}
            />
          )}
          {tab === "specs" && <SpecsTab projectId={project.id} />}
          {tab === "auth" && <AuthTab projectId={project.id} info={info} />}
          {tab === "databases" && <DatabasesTab projectId={project.id} />}
          {tab === "context" && <ContextTab project={project} onSaved={saved} />}
          {tab === "quality" && <QualityTab project={project} onSaved={saved} />}
          {tab === "settings" && (
            <SettingsTab
              project={project}
              tenant={info.tenant?.slug}
              userCheck={shares && <ProjectUserCheck projectId={project.id} check={check.data} error={check.error} onChanged={check.reload} />}
              onSaved={saved}
            />
          )}
        </WriteGuard>
        {tab === "calls" && <CallsTab projectId={project.id} />}
        {tab === "audit" && <AuditTab projectId={project.id} />}
        {tab === "connect" && <ConnectTab project={project} info={info} onSaved={saved} />}
      </div>
      {!managed && children}
    </div>
    </LinkedProject>
  );
}

/** Operator mode: the project's URL on the tenant's own origin. */
function TenantAddress({ tenant, slug }: { tenant: string; slug: string }) {
  const { url, error } = useTenantEndpoint(tenant, slug);
  if (error) return <p role="alert" className="text-sm text-destructive">{error}</p>;
  return url ? <McpAddress url={url} /> : <Skeleton className="h-10 w-full" />;
}
