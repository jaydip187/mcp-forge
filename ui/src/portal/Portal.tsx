import { useEffect, useState, type ComponentProps } from "react";
import { KeyRoundIcon, LogOutIcon, MonitorOffIcon, XIcon , TriangleAlertIcon } from "lucide-react";
import { toast } from "sonner";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Centered, Shell } from "@/shell/Shell";
import { StatePage } from "@/components/StatePage";
import { client, message, SessionProvider } from "./context";
import { pageBrand } from "@/lib/brand";
import { siteBase } from "./client";
import { passwordChanged } from "./signIn";
import { href, parseHash, visiblePages, type Route } from "./routes";
import { needsUserCheck, UserCheckSaved } from "./userCheck";
import type { Session } from "./types";
import { ApprovalsProvider, useApprovals } from "@/lib/approvals";
import { Approvals, portalApprovals } from "./pages/Approvals";
import { Overview } from "./pages/Overview";
import { ServerPage, Servers } from "./pages/Servers";
import { Secrets } from "./pages/Secrets";
import { Members } from "./pages/Members";
import { MyKeys } from "./pages/MyKeys";
import { Keys } from "./pages/Keys";
import { Apps } from "./pages/Apps";
import { Connections } from "./pages/Connections";
import { Domains } from "./pages/Domains";
import { Branding } from "./pages/Branding";
import { brandStyle, pageTitle, type PublicBranding } from "./branding";
import { Calls } from "./pages/Calls";
import { UserCheck } from "./pages/UserCheck";
import { Users } from "./pages/Users";
import { Access } from "./pages/Access";
import { Connect } from "./pages/Connect";
import { Verify } from "./pages/Verify";

function useRoute(): Route {
  const [route, setRoute] = useState(() => parseHash(window.location.hash));
  useEffect(() => {
    const on = () => setRoute(parseHash(window.location.hash));
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return route;
}

function Page({ route, session }: { route: Route; session: Session }) {
  // Pages the session doesn't offer (the API refuses them anyway).
  if (route.page !== "server" && !session.pages.includes(route.page))
    return (
      <StatePage
        kind="forbidden"
        title="This page isn't open to you"
        description="Your role in this workspace doesn't include it. Ask an admin of the workspace if you need it."
        actions={
          <Button asChild>
            <a href={href({ page: "overview" })}>Back to the overview</a>
          </Button>
        }
      />
    );
  switch (route.page) {
    case "overview":
      return <Overview />;
    case "servers":
      return <Servers />;
    case "server":
      return <ServerPage key={route.slug} slug={route.slug} />;
    case "secrets":
      return <Secrets />;
    case "members":
      return <Members />;
    case "keys":
      return <Keys />;
    case "my-keys":
      return <MyKeys />;
    case "apps":
      return <Apps />;
    case "connections":
      return <Connections />;
    case "domains":
      return <Domains />;
    case "user-check":
      return <UserCheck />;
    case "branding":
      return <Branding />;
    case "approvals":
      return <Approvals />;
    case "calls":
      return <Calls />;
    case "users":
      return <Users />;
    case "access":
      return <Access />;
    case "connect":
      return <Connect />;
    case "verify":
      return <Verify />;
  }
}

/** The frame, with the number of waiting calls next to Approvals. */
function PortalShell({ nav, ...props }: ComponentProps<typeof Shell>) {
  const waiting = useApprovals().pending?.length ?? 0;
  return <Shell {...props} nav={nav.map((n) => (n.id === "approvals" ? { ...n, waiting } : n))} />;
}

function SignOut() {
  // A plain form post: the server clears the cookie and shows the signed-out page.
  return (
    <form method="post" action={`${siteBase()}/auth/logout`}>
      <Button type="submit" variant="ghost" size="sm" className="w-full justify-start">
        <LogOutIcon /> Sign out
      </Button>
    </form>
  );
}

/** Ends every session of the signed-in person here, this one included. */
function SignOutEverywhere({ csrf }: { csrf: string }) {
  const [busy, setBusy] = useState(false);
  async function go() {
    setBusy(true);
    try {
      const r = await fetch(`${siteBase()}/auth/sign-out-everywhere`, {
        method: "POST",
        headers: { "x-csrf-token": csrf, accept: "application/json" },
        credentials: "same-origin",
      });
      if (!r.ok) throw new Error(`Couldn't sign out everywhere (${r.status})`);
      window.location.assign(`${siteBase()}/`);
    } catch (e) {
      toast.error(message(e));
      setBusy(false);
    }
  }
  return (
    <Button variant="ghost" size="sm" className="w-full justify-start" onClick={go} disabled={busy}>
      <MonitorOffIcon /> Sign out everywhere
    </Button>
  );
}

/** Shown once after an admin's password was reset by someone else. */
function ResetNotice({ notice }: { notice: NonNullable<Session["notice"]> }) {
  const [open, setOpen] = useState(true);
  if (!open) return null;
  const at = new Date(notice.reset_at);
  const date = Number.isNaN(at.getTime()) ? notice.reset_at : at.toLocaleString();
  return (
    <Alert className="mb-4 pr-12" role="status">
      <AlertDescription>
        Your password was reset by {notice.reset_by} on {date}. If this wasn't expected, contact support.
      </AlertDescription>
      <Button variant="ghost" size="icon-sm" className="absolute top-2 right-2" aria-label="Dismiss" onClick={() => setOpen(false)}>
        <XIcon />
      </Button>
    </Alert>
  );
}

/** Stays until an address is saved, so it has no way to dismiss it. */
function UserCheckWarning() {
  return (
    <Alert className="mb-4" role="status">
      <TriangleAlertIcon aria-hidden />
      <AlertDescription className="text-foreground">
        New people aren't checked against your system.{" "}
        <a className="font-medium underline underline-offset-4" href={href({ page: "user-check" })}>
          Set up the user check
        </a>
        .
      </AlertDescription>
    </Alert>
  );
}

export function Portal() {
  const route = useRoute();
  const [session, setSession] = useState<Session | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [checkSaved, setCheckSaved] = useState<boolean | null>(null);
  const [brand, setBrand] = useState<PublicBranding | null>(null);
  useEffect(() => {
    client
      .get<Session>("/session")
      .then((s) => {
        client.setCsrf(s.csrf);
        setSession(s);
      })
      .catch((e) => setError(message(e)));
    // The tenant's look; the default theme if it can't be read.
    fetch(`${siteBase()}/api/branding`, { credentials: "same-origin" })
      .then((r) => (r.ok ? (r.json() as Promise<PublicBranding>) : null))
      .then((b) => {
        if (!b) return;
        setBrand(b);
      })
      .catch(() => {});
  }, []);
  // The page's own tag until the answer is here.
  const look = brand?.effective ?? pageBrand();
  // The brand's links and rings depend on the theme, so apply it again when that changes.
  useEffect(() => {
    if (!brand) return;
    const root = document.documentElement;
    let applied: string[] = [];
    const apply = () => {
      for (const k of applied) root.style.removeProperty(k);
      const vars = brandStyle(brand, root.classList.contains("dark"));
      for (const [k, v] of Object.entries(vars)) root.style.setProperty(k, v);
      applied = Object.keys(vars);
    };
    apply();
    const watch = new MutationObserver(apply);
    watch.observe(root, { attributes: true, attributeFilter: ["class"] });
    return () => watch.disconnect();
  }, [brand]);
  // Set from both, so it doesn't matter which answer comes back first.
  useEffect(() => {
    document.title = pageTitle(look, session?.tenant.name ?? null);
  }, [look, session]);
  // Back from the change-password page. Waits for the session, as the frame shows the message.
  useEffect(() => {
    if (!session) return;
    const { changed, address } = passwordChanged(window.location.pathname, window.location.search, window.location.hash);
    if (!changed) return;
    window.history.replaceState(null, "", address);
    toast.success("Password changed. You're signed out everywhere else.");
  }, [session]);
  if (error) return <Centered>{error}</Centered>;
  if (!session) return <Centered>Loading…</Centered>;
  const person = session.login ?? session.person.email ?? session.person.name ?? undefined;
  const nav = visiblePages(session.pages).map((n) => ({
    ...n,
    href: href({ page: n.id } as Route),
  }));
  const active = route.page === "server" ? "servers" : route.page;
  return (
    <SessionProvider value={session}>
      <ApprovalsProvider source={portalApprovals}>
        <PortalShell
          title={look?.name || session.tenant.name}
          look={look ?? undefined}
          subtitle={look?.tenant ?? person}
          nav={nav}
          active={session.pages.includes(active) ? active : "overview"}
          footer={
            <>
              {look?.tenant && person && (
                <p className="truncate px-2 text-xs text-muted-foreground">
                  Signed in as <span className="font-medium text-foreground">{person}</span>
                </p>
              )}
              {session.can_change_password && (
                <Button asChild variant="ghost" size="sm" className="w-full justify-start">
                  <a href={`${siteBase()}/auth/change-password`}>
                    <KeyRoundIcon /> Change password
                  </a>
                </Button>
              )}
              <SignOut />
              <SignOutEverywhere csrf={session.csrf} />
              {look?.powered_by && <p className="px-2 text-xs text-muted-foreground">Powered by {look.powered_by}</p>}
            </>
          }
        >
          {session.notice && <ResetNotice notice={session.notice} />}
          {needsUserCheck(session, checkSaved) && <UserCheckWarning />}
          <UserCheckSaved.Provider value={setCheckSaved}>
            <Page route={route} session={session} />
          </UserCheckSaved.Provider>
        </PortalShell>
      </ApprovalsProvider>
    </SessionProvider>
  );
}
