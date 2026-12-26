import { useEffect, useLayoutEffect, useRef, useState, type ComponentType, type ReactNode } from "react";
import {
  BuildingIcon,
  ChevronRightIcon,
  LayersIcon,
  LayoutGridIcon,
  Loader2Icon,
  LogOutIcon,
  PlusIcon,
  PaletteIcon,
  ScrollTextIcon,
  SettingsIcon,
  ShieldCheckIcon,
  UsersIcon,
  ArrowUpCircleIcon,
  FolderIcon,
  RotateCwIcon,
  ArrowLeftIcon,
} from "lucide-react";
import { toast } from "sonner";

import { api, ApiError, auth, canWriteFrom, operatorCanWrite, operatorSession, reportCrash, setUnauthorizedHandler, type Whoami } from "@/api";
import { Button } from "@/components/ui/button";
import { CrashBoundary } from "@/components/CrashScreen";
import { Logo } from "@/components/Logo";
import { filterProjects, SidebarSearch } from "@/components/SidebarSearch";
import { StatePage } from "@/components/StatePage";
import { NotFoundPage } from "@/components/NotFoundPage";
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
import { Approvals, operatorApprovals } from "@/console/Approvals";
import { WaitingBadge } from "@/components/WaitingBadge";
import { ApprovalsProvider, useApprovals, type ApprovalsSource } from "@/lib/approvals";
import { moveHeld } from "@/lib/leaveGuard";
import { DashboardHistory, useMissingPage, useRememberPage } from "@/lib/missingPage";
import { answersApprovals, canBrand, consoleHref, mainNav, noProjectsHint, pageAvailable, parseOperatorRoute, type ConsoleRoute, type NavId } from "@/lib/nav";
import { SettingsPage } from "@/settings/SettingsPage";
import { PermissionsProvider, usePermissions, WriteGuard } from "@/lib/permissions";
import { ProjectsProvider, useProjects } from "@/lib/projects";
import { href, parseRoute, type ProjectTab, type Route } from "@/lib/router";
import { clearOperatorTarget, isOperatorMode, setTarget } from "@/lib/target";
import { loginAddress, OPERATOR_LOGIN, operatorPage, returnHash } from "@/lib/operatorLogin";
import { BrandingPage } from "@/branding/BrandingPage";
import { useBrand } from "@/lib/brand";
import { holdLight } from "@/lib/theme";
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
import { ToolPage } from "@/pages/LinkedTool";
import { Login } from "@/pages/Login";
import { OperatorForgot } from "@/pages/OperatorForgot";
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
  if (document.querySelector('meta[name="forge-not-found"][content="1"]')) return <NotFoundPage fullScreen />;
  return operatorMode ? <OperatorApp /> : <SelfHostedApp />;
}

function Dashboard({ hash, children }: { hash: string; children: ReactNode }) {
  const [previous, remember] = useState<string | null>(null);
  return <DashboardHistory.Provider value={{ hash, previous, remember }}>{children}</DashboardHistory.Provider>;
}

function SelfHostedApp() {
  const [gate, setGate] = useState<Gate>({ state: "checking" });
  const hash = useHash();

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
  const route = parseRoute(hash);
  const signedOut = () => setGate({ state: "login" });

  return (
    <TooltipProvider>
      {gate.state === "setup" && <Setup onSignedIn={() => void check()} />}
      {gate.state === "login" && <Login onSignedIn={() => void check()} />}
      {gate.state === "down" && <ServerDown message={gate.message} onRetry={() => void check()} />}
      {gate.state === "ready" && route.name === "consent" && (
        <ConsentPage key={route.requestId} requestId={route.requestId} user={gate.user} onSignedOut={signedOut} />
      )}
      {gate.state === "ready" && route.name !== "consent" && (
        <PermissionsProvider user={gate.user} access={gate.access}>
          <ProjectsProvider>
            <ApprovalsProvider source={selfHostedApprovals}>
              <Dashboard hash={hash}>
                <Shell route={route} info={gate.info} user={gate.user} onSignedOut={signedOut} />
              </Dashboard>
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

const selfHostedApprovals: ApprovalsSource = {
  list: () => api.listApprovals(),
  answer: (id, approve) => (approve ? api.approve(id) : api.deny(id)),
  page: "#/approvals",
};

type OperatorGate =
  | { state: "checking" }
  | { state: "login" }
  | { state: "ready"; who: Whoami }
  | { state: "down"; message: string };

function OperatorApp() {
  const page = operatorPage(window.location.pathname);
  return page === "forgot" ? <OperatorForgot /> : <OperatorSession signingIn={page === "login"} />;
}

/** The dashboard for a signed-in operator, and its sign-in page. Each has
 * its own address; going from one to the other keeps the dashboard page. */
function OperatorSession({ signingIn }: { signingIn: boolean }) {
  const [gate, setGate] = useState<OperatorGate>({ state: "checking" });
  const checkId = useRef(0);

  function signedOut() {
    checkId.current++;
    clearOperatorTarget();
    if (signingIn) setGate({ state: "login" });
    else window.location.replace(loginAddress(window.location.hash));
  }

  function signedIn(who: Whoami) {
    if (signingIn) window.location.replace(`/${returnHash(window.location.search)}`);
    else setGate({ state: "ready", who });
  }

  // From the first moment, before it is known whether to show the form.
  useLayoutEffect(() => (signingIn ? holdLight() : undefined), [signingIn]);

  const [client] = useState(() => makeConsoleClient({ onSignedOut: signedOut }));

  async function check() {
    // A retry may finish after another check has already restored the session.
    const id = ++checkId.current;
    try {
      const who = await operatorSession.status();
      if (id === checkId.current) signedIn(who);
    } catch (e) {
      if (id !== checkId.current) return;
      if (e instanceof ApiError && e.status === 401) signedOut();
      else setGate({ state: "down", message: e instanceof Error ? e.message : String(e) });
    }
  }

  useEffect(() => {
    setTarget({ kind: "none" });
    setUnauthorizedHandler(signedOut);
    void check();
    return () => {
      checkId.current++;
      setUnauthorizedHandler(() => {});
    };
  }, []);
  useRetryWhileDown(gate.state === "down", check);

  async function signOut() {
    clearOperatorTarget();
    setGate({ state: "checking" });
    try {
      await operatorSession.logout();
    } catch {
      toast.error("Could not confirm sign-out. Your session may still be active.");
      return check();
    }
    window.location.replace(OPERATOR_LOGIN);
  }

  return (
    <TooltipProvider>
      {gate.state === "checking" && <Loading />}
      {gate.state === "login" && <Login operator onSignedIn={signedIn} />}
      {gate.state === "down" && <ServerDown message={gate.message} onRetry={() => void check()} />}
      {gate.state === "ready" && <OperatorRoutes who={gate.who} client={client} onSignOut={signOut} />}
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
    const on = () => {
      if (!moveHeld()) setHash(window.location.hash);
    };
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return hash;
}

/** A console page, or a tenant's builder. */
function OperatorRoutes({ who, client, onSignOut }: { who: Whoami; client: ConsoleClient; onSignOut: () => void }) {
  const hash = useHash();
  const r = parseOperatorRoute(hash, who.home_tenant, who.scopes);
  // No tenant open: builder calls are refused before they're sent, never sent to /api.
  if (r.area === "console") setTarget({ kind: "none" });
  const [approvals] = useState(() => operatorApprovals(client));
  const page = (
    <Dashboard hash={hash}>
      {r.area === "tenant"
        ? <OperatorTenant key={r.tenant} tenant={r.tenant} route={r.route} who={who} onSignOut={onSignOut} />
        : <ConsolePages route={r.route} who={who} client={client} onSignOut={onSignOut} />}
    </Dashboard>
  );
  return answersApprovals(who.home_tenant, who.scopes) ? <ApprovalsProvider source={approvals}>{page}</ApprovalsProvider> : page;
}

function ConsolePages({ route, who, client, onSignOut }: { route: ConsoleRoute; who: Whoami; client: ConsoleClient; onSignOut: () => void }) {
  useRememberPage(route.page === "tenants" || route.page === "templates" || route.page === "branding" || route.page === "audit" || route.page === "approvals" || route.page === "settings");
  const active = route.page === "tenant" ? "tenants" : route.page === "template" ? "templates" : route.page;
  const labels = { tenants: "Tenants", templates: "Templates", branding: "Branding", audit: "Audit log", approvals: "Approvals", settings: "Settings", notFound: "Not found", unavailable: "No access" };
  const crumbs: Crumb[] =
    route.page === "tenant"
      ? [{ label: "Tenants", href: consoleHref.tenants() }, { label: route.slug }]
      : route.page === "template"
        ? [{ label: "Templates", href: consoleHref.templates() }, { label: route.slug }]
        : [{ label: labels[route.page] }];
  return (
    <PermissionsProvider user={null} access={null} operatorCanWrite={canWriteFrom(who)} who={who}>
      <Frame sidebar={<AppSidebar active={active === "notFound" || active === "unavailable" ? null : active} activeProject={null} user={null} onSignedOut={onSignOut} operator={who} />} crumbs={crumbs}>
        <div className="space-y-8">
          {route.page === "notFound" && <NotFoundPage />}
          {route.page === "unavailable" && (
            <StatePage kind="unavailable" title="No dashboard access" description="Ask an administrator for read access to tenants, templates or the audit log." />
          )}
          {route.page === "tenants" && <Tenants client={client} />}
          {route.page === "tenant" && <TenantPage key={route.slug} client={client} slug={route.slug} />}
          {route.page === "templates" && <Templates client={client} />}
          {route.page === "template" && <TemplatePage key={route.slug} client={client} slug={route.slug} />}
          {route.page === "branding" &&
            (canBrand(who.scopes) ? (
              <BrandingPage client={client} />
            ) : (
              <StatePage kind="forbidden" title="This page isn't open to you" description="Changing the product's name and look needs the branding:write permission." />
            ))}
          {route.page === "audit" && <Audit client={client} />}
          {route.page === "approvals" &&
            (answersApprovals(who.home_tenant, who.scopes) ? (
              <Approvals home={who.home_tenant} canOpen={who.scopes.includes("tenants:read")} />
            ) : (
              <StatePage
                kind="forbidden"
                title="This page isn't open to you"
                description="It shows calls waiting in My projects. Answering them needs the projects:write permission."
              />
            ))}
          {route.page === "settings" && <SettingsPage client={client} who={who} tab={route.tab} op={route.op} />}
        </div>
      </Frame>
    </PermissionsProvider>
  );
}

/** The builder for one tenant, loaded through its builder API. */
function OperatorTenant({ tenant, route, who, onSignOut }: { tenant: string; route: Route; who: Whoami; onSignOut: () => void }) {
  // Set while rendering, so the pages' first calls already go to this tenant.
  setTarget({ kind: "operator", tenant });
  const [info, setInfo] = useState<{ info: ServerInfo } | { error: string; status?: number } | null>(null);
  const missing = useMissingPage(info && "error" in info ? info.status : undefined);

  useEffect(() => {
    let live = true;
    api.info().then(
      (i) => live && setInfo({ info: i }),
      (e) => live && setInfo({ error: e instanceof Error ? e.message : String(e), status: e instanceof ApiError ? e.status : undefined }),
    );
    return () => {
      live = false;
    };
  }, []);

  if (!info) return <Loading />;
  if (missing) return <NotFoundPage fullScreen />;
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
  // A suspended or deleting tenant takes no writes: read-only.
  return (
    <PermissionsProvider user={null} access={null} operatorCanWrite={operatorCanWrite(who, info.info)} who={who}>
      <ProjectsProvider>
        <Shell route={route} info={info.info} user={null} onSignedOut={onSignOut} operator={who} tenant={tenant} />
      </ProjectsProvider>
    </PermissionsProvider>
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
        <header className="sticky top-0 z-20 border-b bg-background/90 backdrop-blur">
          <div className="workspace-bar">
            <SidebarTrigger />
            <Separator orientation="vertical" className="mr-1 data-vertical:self-center data-vertical:h-4" />
            <Breadcrumbs crumbs={crumbs} />
            <div className="ml-auto">
              <ThemeToggle />
            </div>
          </div>
        </header>
        {!online && <OfflineBanner onRetry={retryNow} />}
        <main className="workspace-rail @container/workspace min-w-0 pt-6 pb-16 md:pt-8">
          <CrashBoundary resetKey={window.location.hash} send={reportCrash}>
            {children}
          </CrashBoundary>
        </main>
      </SidebarInset>
    </SidebarProvider>
  );
}

function Shell({
  route,
  info,
  user,
  onSignedOut,
  operator,
  tenant,
}: {
  route: Route;
  info: ServerInfo;
  user: User | null;
  onSignedOut: () => void;
  operator?: Whoami;
  /** Operator mode: the tenant being built for. */
  tenant?: string;
}) {
  const activeProject = "projectId" in route ? route.projectId : null;
  const isHome = !!operator && !!tenant && operator.home_tenant === tenant;
  const crumbs = useBuilderCrumbs(route, isHome ? "All projects" : "Projects");
  const active: NavId | null = isHome ? "my-projects" : operator ? "tenants" : route.name === "home" ? "projects" : route.name === "approvals" ? "approvals" : route.name === "users" ? "users" : route.name === "upgrade" ? "upgrade" : null;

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
        tenant && !isHome
          ? [{ label: "Tenants", href: consoleHref.tenants() }, { label: tenant, href: consoleHref.tenant(tenant) }, ...crumbs]
          : crumbs
      }
    >
      <Page route={route} info={info} />
    </Frame>
  );
}

type Crumb = { label: ReactNode; href?: string };

/** Where you are in the builder: Projects › project › section. */
function useBuilderCrumbs(route: Route, projectsLabel: string): Crumb[] {
  const { projects, error } = useProjects();
  const crumbs: Crumb[] =
    route.name === "approvals"
      ? [{ label: "Approvals" }]
        : route.name === "users"
          ? [{ label: "Users" }]
          : route.name === "notFound"
            ? [{ label: "Not found" }]
          : route.name === "upgrade"
            ? [{ label: "Upgrade to hosted" }]
            : [{ label: projectsLabel, href: href.home() }];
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

function Page({ route, info }: { route: Route; info: ServerInfo }) {
  const { operator } = usePermissions();
  const available = pageAvailable(route, operator);
  useRememberPage(available && route.name !== "notFound" && !("projectId" in route));
  // Hidden in operator mode, also when the hash is typed by hand.
  if (!available)
    return (
      <StatePage
        kind="unavailable"
        title="Not available here"
        description="This page is for self-hosted installs. A tenant's people and keys are managed in the console."
        actions={
          <Button asChild variant="outline">
            <a href={href.home()}>Back to projects</a>
          </Button>
        }
      />
    );
  switch (route.name) {
    case "notFound":
      return <NotFoundPage />;
    case "home":
      return <Home />;
    case "approvals":
      return <ApprovalsPage />;
    case "consent":
      // Self-hosted shows it outside the dashboard; an operator can't answer.
      return <NotFoundPage />;
    case "users":
      return <UsersPage />;
    case "upgrade":
      return <UpgradePage />;
    case "project":
      return <ProjectPage key={route.projectId} projectId={route.projectId} tab={route.tab} info={info} />;
    case "import":
    case "reimport":
      return (
        <ProjectPage key={route.projectId} projectId={route.projectId} info={info}>
          <WriteGuard projectId={route.projectId}>
            {route.name === "import"
              ? <ImportPage projectId={route.projectId} />
              : <ReimportPage key={route.specId} projectId={route.projectId} specId={route.specId} />}
          </WriteGuard>
        </ProjectPage>
      );
    case "tool":
      // New tools open in a dialog over the tool list.
      if (!route.toolId)
        return (
          <ProjectPage key={route.projectId} projectId={route.projectId} tab="tools" info={info}>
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
          </ProjectPage>
        );
      // Read-only users see the tool; inputs, Save and the test console are disabled.
      {
        const key = `${route.projectId}/${route.toolId}`;
        const editor = (
          <WriteGuard projectId={route.projectId}>
            <ToolEditor key={key} projectId={route.projectId} toolId={route.toolId} />
          </WriteGuard>
        );
        // Only hosted projects can be linked to a shared one.
        if (!operator || !info.tenant) return editor;
        return <ToolPage key={key} projectId={route.projectId} toolId={route.toolId} tenant={info.tenant.slug} editor={editor} />;
      }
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
  branding: PaletteIcon,
  audit: ScrollTextIcon,
  settings: SettingsIcon,
};

/** Calls waiting for approval (the link is shown only under the approvals poll). */
function ApprovalsBadge() {
  return <WaitingBadge count={useApprovals().pending?.length ?? 0} />;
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
  /** Operator mode: the open tenant. */
  tenant?: string;
}) {
  const { isAdmin } = usePermissions();
  const { name } = useBrand();
  const { setOpenMobile } = useSidebar();
  // On phones the sidebar is a sheet; close it once a link is followed.
  const close = () => setOpenMobile(false);
  const nav = mainNav({ operator: !!operator, isAdmin, home: operator?.home_tenant, scopes: operator?.scopes });
  const groups = [...new Set(nav.map((item) => item.group))];
  const [projectQuery, setProjectQuery] = useState("");
  return (
    <Sidebar>
      <SidebarHeader className="gap-2 px-3 pt-0 pb-2">
        <a
          href={nav[0]?.href ?? "#/"}
          onClick={close}
          className="flex h-14 items-center gap-2.5 rounded-md px-1 outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <Logo className="size-7" />
          <span className="min-w-0 leading-tight">
            <span className="block truncate text-sm font-semibold tracking-tight">{name}</span>
            <span className="block truncate font-mono text-[11px] text-faint">
              {operator ? "Operator workspace" : `${window.location.host}${version ? ` · v${version}` : ""}`}
            </span>
          </span>
        </a>
        {!operator && <SidebarSearch value={projectQuery} onChange={setProjectQuery} />}
      </SidebarHeader>
      <SidebarContent>
        {groups.map((group) => (
          <SidebarGroup key={group ?? "main"}>
            {group && <SidebarGroupLabel>{group}</SidebarGroupLabel>}
            <SidebarMenu>
              {nav.filter((n) => n.group === group).map((n) => {
                const Icon = NAV_ICON[n.id];
                return (
                  <SidebarMenuItem key={n.id}>
                    <SidebarMenuButton asChild isActive={n.id === active}>
                      <a href={n.href} onClick={close} aria-current={n.id === active ? "page" : undefined}>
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
        ))}
        {!operator && <ProjectsGroup activeProject={activeProject} close={close} query={projectQuery} />}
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
              <LogOutIcon /> Sign out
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

/** Self-hosted project shortcuts. */
function ProjectsGroup({ activeProject, close, query }: { activeProject: string | null; close: () => void; query: string }) {
  const { projects } = useProjects();
  const { isAdmin } = usePermissions();
  return (
    <SidebarGroup>
      <SidebarGroupLabel>Projects</SidebarGroupLabel>
      {isAdmin && (
        <SidebarGroupAction asChild title="New project">
          <a href={`${href.home()}?new`} onClick={close} aria-label="New project">
            <PlusIcon />
          </a>
        </SidebarGroupAction>
      )}
      <SidebarGroupContent>
        <SidebarMenu>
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
                    <span className="truncate font-mono text-[11px] text-muted-foreground">/mcp/{p.slug}</span>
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
