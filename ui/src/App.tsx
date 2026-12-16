import { useEffect, useState, type ComponentType, type ReactNode } from "react";
import {
  BuildingIcon,
  ChevronRightIcon,
  LayersIcon,
  LayoutGridIcon,
  Loader2Icon,
  LogOutIcon,
  PlusIcon,
  ScrollTextIcon,
  ShieldCheckIcon,
  UsersIcon,
  ArrowUpCircleIcon,
  FolderIcon,
  RotateCwIcon,
  ArrowLeftIcon,
} from "lucide-react";

import { api, ApiError, auth, canWriteFrom, operator, operatorCanWrite, setUnauthorizedHandler, type Whoami } from "@/api";
import { AuthLayout } from "@/components/AuthLayout";
import { Field } from "@/components/FormSection";
import { PasswordInput } from "@/components/PasswordInput";
import { Button } from "@/components/ui/button";
import { Logo } from "@/components/Logo";
import { filterProjects, SidebarSearch } from "@/components/SidebarSearch";
import { StatePage } from "@/components/StatePage";
import { OfflineBanner } from "@/components/ErrorBanner";
import { useOnline } from "@/lib/online";
import { ThemeToggle } from "@/components/ThemeToggle";
import { UserMenu } from "@/components/UserMenu";
import { Separator } from "@/components/ui/separator";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupAction,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarProvider,
  SidebarTrigger,
  useSidebar,
} from "@/components/ui/sidebar";
import { Toaster } from "@/components/ui/sonner";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Audit } from "@/console/Audit";
import { makeConsoleClient, type ConsoleClient } from "@/console/client";
import { Templates, TemplatePage } from "@/console/Templates";
import { Tenants, TenantPage } from "@/console/Tenants";
import { ApprovalsProvider, useApprovals } from "@/lib/approvals";
import { consoleHref, mainNav, noProjectsHint, pageAvailable, parseOperatorRoute, type ConsoleRoute, type NavId } from "@/lib/nav";
import { PermissionsProvider, usePermissions, WriteGuard } from "@/lib/permissions";
import { ProjectsProvider, useProjects } from "@/lib/projects";
import { href, useRoute, type ProjectTab, type Route } from "@/lib/router";
import { isOperatorMode, OPERATOR_TOKEN_KEY, setTarget } from "@/lib/target";
import { cn } from "@/lib/utils";
import { ApprovalsPage } from "@/pages/ApprovalsPage";
import { ConsentPage } from "@/pages/ConsentPage";
import { UsersPage } from "@/pages/UsersPage";
import { UpgradePage } from "@/pages/UpgradePage";
import { Home } from "@/pages/Home";
import { ImportPage } from "@/pages/ImportPage";
import { ProjectPage } from "@/pages/ProjectPage";
import { ReimportPage } from "@/pages/ReimportPage";
import { GraphqlToolEditor } from "@/pages/GraphqlToolEditor";
import { NosqlToolEditor } from "@/pages/NosqlToolEditor";
import { ChainToolEditor } from "@/pages/ChainToolEditor";
import { SqlToolEditor } from "@/pages/SqlToolEditor";
import { ToolEditor } from "@/pages/ToolEditor";
import { Login } from "@/pages/Login";
import { Setup } from "@/pages/Setup";
import type { Access, ServerInfo, User } from "@/types";

type Gate =
  | { state: "checking" }
  | { state: "setup" }
  | { state: "login" }
  | { state: "ready"; info: ServerInfo; user: User | null; access: Record<string, Access> | null }
  | { state: "down"; message: string };

export default function App() {
  const [operatorMode] = useState(isOperatorMode);
  return operatorMode ? <OperatorApp /> : <SelfHostedApp />;
}

function SelfHostedApp() {
  const [gate, setGate] = useState<Gate>({ state: "checking" });

  async function check() {
    try {
      const status = await auth.status();
      if (status.login_required && !status.user) {
        setGate({ state: status.setup_required ? "setup" : "login" });
        return;
      }
      setGate({ state: "ready", info: await api.info(), user: status.user, access: status.access });
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) setGate({ state: "login" });
      else setGate({ state: "down", message: e instanceof Error ? e.message : String(e) });
    }
  }

  useEffect(() => {
    setUnauthorizedHandler(() => setGate({ state: "login" }));
    void check();
  }, []);
  useRetryWhileDown(gate.state === "down", check);

  return (
    <TooltipProvider>
      {gate.state === "setup" && <Setup onSignedIn={() => void check()} />}
      {gate.state === "login" && <Login onSignedIn={() => void check()} />}
      {gate.state === "down" && <ServerDown message={gate.message} onRetry={() => void check()} />}
      {gate.state === "ready" && (
        <PermissionsProvider user={gate.user} access={gate.access}>
          <ProjectsProvider>
            <ApprovalsProvider>
              <Shell info={gate.info} user={gate.user} onSignedOut={() => setGate({ state: "login" })} />
            </ApprovalsProvider>
          </ProjectsProvider>
        </PermissionsProvider>
      )}
      <Toaster position="bottom-right" />
    </TooltipProvider>
  );
}

/** Nothing loaded because the server didn't answer: retries on its own every 5 seconds. */
function ServerDown({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <StatePage
      kind="offline"
      fullScreen
      actions={
        <Button type="button" onClick={onRetry}>
          <RotateCwIcon /> Retry now
        </Button>
      }
      details={message}
    />
  );
}

function useRetryWhileDown(down: boolean, retry: () => Promise<void>) {
  useEffect(() => {
    if (!down) return;
    const t = setInterval(() => void retry(), 5000);
    return () => clearInterval(t);
  }, [down, retry]);
}

type OperatorGate =
  | { state: "checking" }
  | { state: "token" }
  | { state: "ready"; who: Whoami }
  | { state: "down"; message: string };

/**
 * Operator mode (the hosted console, `{base}/console`): no `/api/info` or
 * `/auth/status`. `whoami` says who the token is and whether it may write.
 * The console pages (Tenants, Templates, Audit) talk to the operator API;
 * opening a tenant (`#/t/{slug}/...`) points every builder call at that
 * tenant's builder API.
 */
function OperatorApp() {
  const [gate, setGate] = useState<OperatorGate>(() =>
    sessionStorage.getItem(OPERATOR_TOKEN_KEY) ? { state: "checking" } : { state: "token" },
  );
  // The console pages' client. It shares the token and drops it on a 401.
  const [client] = useState(() => makeConsoleClient({ onSignedOut: () => setGate({ state: "token" }) }));

  async function check() {
    try {
      setGate({ state: "ready", who: await operator.whoami() });
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) setGate({ state: "token" });
      else setGate({ state: "down", message: e instanceof Error ? e.message : String(e) });
    }
  }

  useEffect(() => {
    setUnauthorizedHandler(() => setGate({ state: "token" }));
    if (client.signedIn()) void check();
  }, [client]);
  useRetryWhileDown(gate.state === "down", check);

  // Signed out or not checked yet: no tenant, so nothing in flight carries on.
  if (gate.state !== "ready") setTarget({ kind: "none" });

  const forget = () => {
    client.signOut();
    setGate({ state: "token" });
  };

  return (
    <TooltipProvider>
      {gate.state === "checking" && <Loading />}
      {gate.state === "token" && (
        <OperatorSignIn
          onToken={(t) => {
            client.signIn(t);
            setGate({ state: "checking" });
            void check();
          }}
        />
      )}
      {gate.state === "down" && <ServerDown message={gate.message} onRetry={() => void check()} />}
      {gate.state === "ready" && <OperatorRoutes who={gate.who} client={client} onForget={forget} />}
      <Toaster position="bottom-right" />
    </TooltipProvider>
  );
}

function Loading() {
  return (
    <main className="grid min-h-svh place-items-center p-6" aria-busy="true">
      <Loader2Icon className="size-6 animate-spin text-muted-foreground" aria-label="Loading" />
    </main>
  );
}

function useHash(): string {
  const [hash, setHash] = useState(() => window.location.hash);
  useEffect(() => {
    const on = () => setHash(window.location.hash);
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return hash;
}

/** A console page, or a tenant's builder. */
function OperatorRoutes({ who, client, onForget }: { who: Whoami; client: ConsoleClient; onForget: () => void }) {
  const r = parseOperatorRoute(useHash());
  if (r.area === "tenant") return <OperatorTenant key={r.tenant} tenant={r.tenant} who={who} onForget={onForget} />;
  // No tenant open: builder calls are refused before they're sent, never sent to /api.
  setTarget({ kind: "none" });
  return <ConsolePages route={r.route} who={who} client={client} onForget={onForget} />;
}

function ConsolePages({ route, who, client, onForget }: { route: ConsoleRoute; who: Whoami; client: ConsoleClient; onForget: () => void }) {
  const active: NavId = route.page === "tenant" || route.page === "tenants" ? "tenants" : route.page === "template" || route.page === "templates" ? "templates" : "audit";
  const crumbs: Crumb[] =
    route.page === "tenant"
      ? [{ label: "Tenants", href: consoleHref.tenants() }, { label: route.slug }]
      : route.page === "template"
        ? [{ label: "Templates", href: consoleHref.templates() }, { label: route.slug }]
        : [{ label: route.page === "audit" ? "Audit log" : route.page === "templates" ? "Templates" : "Tenants" }];
  return (
    <PermissionsProvider user={null} access={null} operatorCanWrite={canWriteFrom(who)} who={who}>
      <Frame sidebar={<AppSidebar active={active} activeProject={null} user={null} onSignedOut={onForget} operator={who} />} crumbs={crumbs}>
        <div className="space-y-8">
          {route.page === "tenants" && <Tenants client={client} />}
          {route.page === "tenant" && <TenantPage key={route.slug} client={client} slug={route.slug} />}
          {route.page === "templates" && <Templates client={client} />}
          {route.page === "template" && <TemplatePage key={route.slug} client={client} slug={route.slug} />}
          {route.page === "audit" && <Audit client={client} />}
        </div>
      </Frame>
    </PermissionsProvider>
  );
}

/** The builder for one tenant, loaded through its builder API. */
function OperatorTenant({ tenant, who, onForget }: { tenant: string; who: Whoami; onForget: () => void }) {
  // Set while rendering, so the pages' first calls already go to this tenant.
  setTarget({ kind: "operator", tenant });
  const [info, setInfo] = useState<{ info: ServerInfo } | { error: string } | null>(null);

  useEffect(() => {
    let live = true;
    api.info().then(
      (i) => live && setInfo({ info: i }),
      (e) => live && setInfo({ error: e instanceof Error ? e.message : String(e) }),
    );
    return () => {
      live = false;
    };
  }, []);

  if (!info) return <Loading />;
  if ("error" in info)
    return (
      <StatePage
        kind="unavailable"
        fullScreen
        title={`Tenant ${tenant} isn't available`}
        description={info.error}
        actions={
          <Button asChild variant="outline">
            <a href={consoleHref.tenants()}>
              <ArrowLeftIcon /> Back to tenants
            </a>
          </Button>
        }
      />
    );
  // No Approvals here: hosted has no people waiting to approve calls.
  // A suspended or deleting tenant takes no writes: read-only.
  return (
    <PermissionsProvider user={null} access={null} operatorCanWrite={operatorCanWrite(who, info.info)} who={who}>
      <ProjectsProvider>
        <Shell info={info.info} user={null} onSignedOut={onForget} operator={who} tenant={tenant} />
      </ProjectsProvider>
    </PermissionsProvider>
  );
}

function OperatorSignIn({ onToken }: { onToken: (t: string) => void }) {
  const [token, setToken] = useState("");
  return (
    <AuthLayout title="Operator sign-in" description="Paste an operator token. It's kept in this tab only and forgotten when you close it.">
      <form
        className="grid gap-5"
        onSubmit={(e) => {
          e.preventDefault();
          onToken(token);
        }}
      >
        <Field id="op-token" label="Operator token">
          <PasswordInput id="op-token" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} autoFocus required />
        </Field>
        <Button type="submit" size="lg" disabled={!token.trim()}>
          Sign in
        </Button>
      </form>
    </AuthLayout>
  );
}

const SECTION: Record<ProjectTab, string> = {
  tools: "Tools",
  specs: "Specs",
  auth: "Auth",
  databases: "Databases",
  context: "Context",
  quality: "Quality",
  calls: "Calls",
  audit: "Audit log",
  connect: "Connect",
  settings: "Settings",
};

/** The app's frame: sidebar, top bar with breadcrumbs, page. */
function Frame({ sidebar, crumbs, children }: { sidebar: ReactNode; crumbs: Crumb[]; children: ReactNode }) {
  const { online, retryNow } = useOnline();
  return (
    <SidebarProvider>
      {sidebar}
      <SidebarInset className="relative isolate min-w-0">
        <header className="sticky top-0 z-20 flex h-13 items-center gap-2 border-b bg-background/85 px-3 backdrop-blur supports-[backdrop-filter]:bg-background/75 sm:px-5">
          <SidebarTrigger className="-ml-1 min-[900px]:hidden" />
          <Separator orientation="vertical" className="mr-1 data-vertical:self-center data-vertical:h-5 min-[900px]:hidden" />
          <Breadcrumbs crumbs={crumbs} />
          <div className="ml-auto">
            <ThemeToggle />
          </div>
        </header>
        {!online && <OfflineBanner onRetry={retryNow} />}
        <main className="mx-auto w-full max-w-[1400px] px-[18px] pt-6 pb-16 md:px-10 md:pt-8">{children}</main>
      </SidebarInset>
    </SidebarProvider>
  );
}

function Shell({
  info,
  user,
  onSignedOut,
  operator,
  tenant,
}: {
  info: ServerInfo;
  user: User | null;
  onSignedOut: () => void;
  operator?: Whoami;
  /** Operator mode: the tenant being built for. */
  tenant?: string;
}) {
  const route = useRoute();
  const activeProject = "projectId" in route ? route.projectId : null;
  const crumbs = useBuilderCrumbs(route);
  const isHome = !!operator && !!tenant && operator.home_tenant === tenant;
  const active: NavId | null = isHome ? "my-projects" : operator ? null : route.name === "home" ? "projects" : route.name === "approvals" ? "approvals" : route.name === "users" ? "users" : route.name === "upgrade" ? "upgrade" : null;

  return (
    <Frame
      sidebar={
        <AppSidebar
          active={active}
          activeProject={activeProject}
          version={info.version}
          user={user}
          onSignedOut={onSignedOut}
          operator={operator}
          tenant={tenant}
        />
      }
      crumbs={
        isHome
          ? // Its "Projects" crumb is My projects itself.
            [{ label: "My projects", href: consoleHref.builder(tenant) }, ...crumbs.slice(crumbs[0]?.label === "Projects" ? 1 : 0)]
          : tenant
            ? [{ label: "Tenants", href: consoleHref.tenants() }, { label: tenant, href: consoleHref.tenant(tenant) }, ...crumbs]
            : crumbs
      }
    >
      <Page route={route} info={info} user={user} />
    </Frame>
  );
}

type Crumb = { label: ReactNode; href?: string };

/** Where you are in the builder: Projects › project › section. */
function useBuilderCrumbs(route: Route): Crumb[] {
  const { projects, error } = useProjects();
  const crumbs: Crumb[] =
    route.name === "approvals"
      ? [{ label: "Approvals" }]
      : route.name === "consent"
        ? [{ label: "Connect an app" }]
        : route.name === "users"
          ? [{ label: "Users" }]
          : route.name === "notFound"
            ? [{ label: "Not found" }]
          : route.name === "upgrade"
            ? [{ label: "Upgrade to hosted" }]
            : [{ label: "Projects", href: href.home() }];
  if (
    route.name !== "home" &&
    route.name !== "approvals" &&
    route.name !== "consent" &&
    route.name !== "users" &&
    route.name !== "upgrade" &&
    route.name !== "notFound"
  ) {
    const project = projects?.find((p) => p.id === route.projectId);
    // Placeholder while the project list loads, so the name doesn't flash in.
    const label =
      projects || error ? (
        (project?.name ?? "Project")
      ) : (
        <Skeleton className="inline-block h-4 w-24 align-middle" aria-label="Loading project" />
      );
    crumbs.push({ label, href: href.project(route.projectId) });
    switch (route.name) {
      case "project":
        crumbs.push({ label: SECTION[route.tab] });
        break;
      case "tool":
        crumbs.push({ label: "Tools", href: href.project(route.projectId) });
        crumbs.push({ label: route.toolId ? "Edit tool" : route.kind === "sql" ? "New SQL tool" : route.kind === "graphql" ? "New GraphQL tool" : route.kind === "nosql" ? "New NoSQL tool" : route.kind === "chain" ? "New chain" : "New HTTP tool" });
        break;
      case "import":
        crumbs.push({ label: "Import" });
        break;
      case "reimport":
        crumbs.push({ label: "Specs", href: href.project(route.projectId, "specs") });
        crumbs.push({ label: "Re-import" });
        break;
    }
  }
  return crumbs;
}

function Breadcrumbs({ crumbs }: { crumbs: Crumb[] }) {
  const last = crumbs.length - 1;
  return (
    <nav aria-label="Breadcrumb" className="min-w-0">
      <ol className="flex min-w-0 items-center gap-1 text-sm">
        {crumbs.map((c, i) => (
          // On phones only the last two crumbs fit.
          <li key={i} className={cn("flex min-w-0 items-center gap-1", i < last - 1 && "hidden sm:flex")}>
            {i > 0 && <ChevronRightIcon className={cn("size-3.5 shrink-0 text-muted-foreground/70", i === last - 1 && "max-sm:hidden")} aria-hidden="true" />}
            {i === last || !c.href ? (
              <span aria-current={i === last ? "page" : undefined} className="truncate font-medium">
                {c.label}
              </span>
            ) : (
              <a
                href={c.href}
                className="truncate rounded-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
              >
                {c.label}
              </a>
            )}
          </li>
        ))}
      </ol>
    </nav>
  );
}

function Page({ route, info, user }: { route: Route; info: ServerInfo; user: User | null }) {
  const { operator } = usePermissions();
  // Hidden in operator mode, also when the hash is typed by hand.
  if (!pageAvailable(route, operator))
    return (
      <StatePage
        kind="unavailable"
        title="Not available here"
        description="This page is for self-hosted mcp-forge. A tenant's people and keys are managed in the console."
        actions={
          <Button asChild variant="outline">
            <a href={href.home()}>Back to projects</a>
          </Button>
        }
      />
    );
  switch (route.name) {
    case "notFound":
      return <NotFound />;
    case "home":
      return <Home />;
    case "approvals":
      return <ApprovalsPage />;
    case "consent":
      return <ConsentPage requestId={route.requestId} user={user} />;
    case "users":
      return <UsersPage />;
    case "upgrade":
      return <UpgradePage />;
    case "project":
      // Same shape as a new tool below, so opening and closing its dialog keeps the page.
      return (
        <>
          <ProjectPage key={route.projectId} projectId={route.projectId} tab={route.tab} info={info} />
          {null}
        </>
      );
    case "import":
      return (
        <WriteGuard projectId={route.projectId}>
          <ImportPage key={route.projectId} projectId={route.projectId} />
        </WriteGuard>
      );
    case "reimport":
      return (
        <WriteGuard projectId={route.projectId}>
          <ReimportPage key={route.specId} projectId={route.projectId} specId={route.specId} />
        </WriteGuard>
      );
    case "tool":
      // New tools open in a dialog over the tool list.
      if (!route.toolId)
        return (
          <>
            <ProjectPage key={route.projectId} projectId={route.projectId} tab="tools" info={info} />
            <WriteGuard projectId={route.projectId}>
              {route.kind === "sql" ? (
                <SqlToolEditor key={`${route.projectId}/new-sql`} projectId={route.projectId} tool={null} />
              ) : route.kind === "chain" ? (
                <ChainToolEditor key={`${route.projectId}/new-chain`} projectId={route.projectId} tool={null} />
              ) : route.kind === "nosql" ? (
                <NosqlToolEditor key={`${route.projectId}/new-nosql`} projectId={route.projectId} tool={null} />
              ) : route.kind === "graphql" ? (
                <GraphqlToolEditor key={`${route.projectId}/new-graphql`} projectId={route.projectId} tool={null} />
              ) : (
                <ToolEditor key={`${route.projectId}/new`} projectId={route.projectId} toolId={null} />
              )}
            </WriteGuard>
          </>
        );
      // Read-only users see the tool; inputs, Save and the test console are disabled.
      return (
        <WriteGuard projectId={route.projectId}>
          <ToolEditor key={`${route.projectId}/${route.toolId}`} projectId={route.projectId} toolId={route.toolId} />
        </WriteGuard>
      );
  }
}

const NAV_ICON: Record<NavId, ComponentType> = {
  projects: LayoutGridIcon,
  approvals: ShieldCheckIcon,
  users: UsersIcon,
  upgrade: ArrowUpCircleIcon,
  "my-projects": FolderIcon,
  tenants: BuildingIcon,
  templates: LayersIcon,
  audit: ScrollTextIcon,
};

/** Calls waiting for approval (self-hosted only, under the approvals poll). */
function ApprovalsBadge() {
  const { pending } = useApprovals();
  if (pending.length === 0) return null;
  return (
    <SidebarMenuBadge className="rounded-full bg-foreground px-1.5 font-semibold text-background peer-data-active/menu-button:text-background" aria-label={`${pending.length} waiting`}>
      {pending.length}
    </SidebarMenuBadge>
  );
}

function AppSidebar({
  active,
  activeProject,
  version,
  user,
  onSignedOut,
  operator,
  tenant,
}: {
  /** The highlighted top link. */
  active: NavId | null;
  activeProject: string | null;
  /** The server's version; unknown on the console pages. */
  version?: string;
  user: User | null;
  onSignedOut: () => void;
  operator?: Whoami;
  /** Operator mode: the open tenant, whose projects are listed. */
  tenant?: string;
}) {
  const { isAdmin } = usePermissions();
  const { setOpenMobile } = useSidebar();
  // On phones the sidebar is a sheet; close it once a link is followed.
  const close = () => setOpenMobile(false);
  const nav = mainNav({ operator: !!operator, isAdmin, home: operator?.home_tenant });
  // The console pages have no tenant open, so no project list.
  const showProjects = !operator || !!tenant;
  const [projectQuery, setProjectQuery] = useState("");
  return (
    <Sidebar>
      <SidebarHeader className="gap-3 px-3 pt-3.5 pb-2">
        <a
          href={operator ? consoleHref.tenants() : href.home()}
          onClick={close}
          className="flex items-center gap-2.5 rounded-md px-1 py-1 outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Logo className="size-7" />
          <span className="min-w-0 leading-tight">
            <span className="block text-sm font-semibold tracking-tight">mcp-forge</span>
            <span className="block truncate font-mono text-[11px] text-faint">
              {operator ? "Operator console" : `${window.location.host}${version ? ` · v${version}` : ""}`}
            </span>
          </span>
        </a>
        {showProjects && <SidebarSearch value={projectQuery} onChange={setProjectQuery} />}
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup>
          <SidebarMenu>
            {nav.map((n) => {
              const Icon = NAV_ICON[n.id];
              return (
                <SidebarMenuItem key={n.id}>
                  <SidebarMenuButton asChild isActive={n.id === active}>
                    <a href={n.href} onClick={close}>
                      <Icon />
                      <span>{n.label}</span>
                    </a>
                  </SidebarMenuButton>
                  {n.id === "approvals" && <ApprovalsBadge />}
                </SidebarMenuItem>
              );
            })}
          </SidebarMenu>
        </SidebarGroup>
        {showProjects && <ProjectsGroup activeProject={activeProject} tenant={tenant} home={operator?.home_tenant} close={close} query={projectQuery} />}
      </SidebarContent>
      <SidebarFooter className="border-t border-sidebar-border">
        {operator ? (
          <div className="grid gap-1 px-2 text-xs text-muted-foreground">
            <p className="truncate">
              <span className="font-medium text-foreground">{operator.name}</span>
              {tenant && <> on {tenant}</>}
            </p>
            {!canWriteFrom(operator) ? <p>Read only (no projects:write)</p> : !isAdmin && <p>Read only (tenant not active)</p>}
            {version && <p>Version {version}</p>}
            <Button type="button" variant="ghost" size="sm" className="justify-start px-0" onClick={onSignedOut}>
              <LogOutIcon /> Forget token
            </Button>
          </div>
        ) : user ? (
          <UserMenu user={user} version={version ?? ""} onSignedOut={onSignedOut} />
        ) : (
          <p className="px-2 text-xs text-muted-foreground">Version {version}</p>
        )}
      </SidebarFooter>
    </Sidebar>
  );
}

/** The projects of this server, or of the open tenant. */
function ProjectsGroup({ activeProject, tenant, home, close, query }: { activeProject: string | null; tenant?: string; home?: string | null; close: () => void; query: string }) {
  const { projects } = useProjects();
  const { isAdmin } = usePermissions();
  const route = useRoute();
  return (
    <SidebarGroup>
      <SidebarGroupLabel>{tenant && tenant === home ? "My projects" : tenant ? `Projects in ${tenant}` : "Projects"}</SidebarGroupLabel>
      {isAdmin && (
        <SidebarGroupAction asChild title="New project">
          <a href={`${href.home()}?new`} onClick={close} aria-label="New project">
            <PlusIcon />
          </a>
        </SidebarGroupAction>
      )}
      <SidebarGroupContent>
        <SidebarMenu>
          {tenant && (
            <SidebarMenuItem>
              <SidebarMenuButton asChild isActive={route.name === "home"}>
                <a href={href.home()} onClick={close}>
                  <LayoutGridIcon />
                  <span>All projects</span>
                </a>
              </SidebarMenuButton>
            </SidebarMenuItem>
          )}
          {projects === null &&
            Array.from({ length: 3 }, (_, i) => (
              <SidebarMenuItem key={i}>
                <SidebarMenuSkeleton />
              </SidebarMenuItem>
            ))}
          {projects && filterProjects(projects, query).length === 0 && projects.length > 0 && (
            <p className="px-2 py-1 text-xs text-muted-foreground">No project matches “{query.trim()}”.</p>
          )}
          {projects && filterProjects(projects, query).map((p) => (
            <SidebarMenuItem key={p.id}>
              <SidebarMenuButton asChild isActive={p.id === activeProject} size="lg" className="h-auto py-1.5">
                <a href={href.project(p.id)} onClick={close}>
                  <span
                    aria-hidden="true"
                    className="grid size-6 shrink-0 place-items-center rounded-md border bg-background text-[11px] font-semibold text-foreground uppercase"
                  >
                    {p.name.slice(0, 1)}
                  </span>
                  <span className="grid min-w-0 leading-tight">
                    <span className="truncate">{p.name}</span>
                    {/* Not the tenant's URL in operator mode (that's on the Connect tab). */}
                    {!tenant && <span className="truncate font-mono text-[11px] text-muted-foreground">/mcp/{p.slug}</span>}
                  </span>
                </a>
              </SidebarMenuButton>
            </SidebarMenuItem>
          ))}
          {projects?.length === 0 && (
            <p className="px-2 py-1 text-xs leading-relaxed text-muted-foreground">{noProjectsHint(isAdmin)}</p>
          )}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  );
}

/** An unknown address, or a project or tool that no longer exists. */
export function NotFound({ description }: { description?: string }) {
  return (
    <StatePage
      kind="notFound"
      description={description}
      actions={
        <>
          <Button asChild>
            <a href={href.home()}>All projects</a>
          </Button>
          <Button type="button" variant="outline" onClick={() => window.history.back()}>
            <ArrowLeftIcon /> Go back
          </Button>
        </>
      }
    />
  );
}
