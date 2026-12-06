import { useEffect, useState } from "react";
import { LogOutIcon } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Centered, Shell } from "@/shell/Shell";
import { client, message, SessionProvider } from "./context";
import { siteBase } from "./client";
import { href, parseHash, visiblePages, type Route } from "./routes";
import type { Session } from "./types";
import { Overview } from "./pages/Overview";
import { ServerPage, Servers } from "./pages/Servers";
import { Secrets } from "./pages/Secrets";
import { Members } from "./pages/Members";
import { Keys } from "./pages/Keys";
import { Apps } from "./pages/Apps";
import { Connections } from "./pages/Connections";
import { Domains } from "./pages/Domains";
import { Branding } from "./pages/Branding";
import { brandStyle, pageTitle, type PublicBranding } from "./branding";
import { Calls } from "./pages/Calls";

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
  // Pages the session doesn't offer fall back to the overview; the API refuses them anyway.
  if (route.page !== "server" && !session.pages.includes(route.page)) return <Overview />;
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
    case "apps":
      return <Apps />;
    case "connections":
      return <Connections />;
    case "domains":
      return <Domains />;
    case "branding":
      return <Branding />;
    case "calls":
      return <Calls />;
  }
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

export function Portal() {
  const route = useRoute();
  const [session, setSession] = useState<Session | null>(null);
  const [error, setError] = useState<string | null>(null);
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
        for (const [k, v] of Object.entries(brandStyle(b))) document.documentElement.style.setProperty(k, v);
      })
      .catch(() => {});
  }, []);
  // Set from both, so it doesn't matter which answer comes back first.
  useEffect(() => {
    document.title = pageTitle(brand, session?.tenant.name ?? null);
  }, [brand, session]);
  if (error) return <Centered>{error}</Centered>;
  if (!session) return <Centered>Loading…</Centered>;
  const nav = visiblePages(session.pages).map((n) => ({
    ...n,
    href: href({ page: n.id } as Route),
  }));
  const active = route.page === "server" ? "servers" : route.page;
  return (
    <SessionProvider value={session}>
      <Shell
        title={brand?.product_name ?? session.tenant.name}
        logo={brand?.logo_url ?? undefined}
        subtitle={session.person.email ?? session.person.name ?? undefined}
        nav={nav}
        active={session.pages.includes(active) ? active : "overview"}
        footer={
          <>
            <SignOut />
            {brand && !brand.hide_powered_by && <p className="px-2 text-xs text-muted-foreground">Powered by mcp-forge</p>}
          </>
        }
      >
        <Page route={route} session={session} />
      </Shell>
    </SessionProvider>
  );
}
