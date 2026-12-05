import { useEffect, useState } from "react";
import { BuildingIcon, LayersIcon, LogOutIcon, ScrollTextIcon } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Logo } from "@/components/Logo";
import { Shell } from "@/shell/Shell";
import { makeConsoleClient } from "./client";
import { Tenants, TenantPage } from "./Tenants";
import { Templates, TemplatePage } from "./Templates";
import { Audit } from "./Audit";

type Route =
  | { page: "tenants" }
  | { page: "tenant"; slug: string }
  | { page: "templates" }
  | { page: "template"; slug: string }
  | { page: "audit" };

export function parseConsoleHash(hash: string): Route {
  const [a, b] = hash.replace(/^#\/?/, "").split("/").filter(Boolean).map(decodeURIComponent);
  if (a === "tenants" && b) return { page: "tenant", slug: b };
  if (a === "templates" && b) return { page: "template", slug: b };
  if (a === "templates") return { page: "templates" };
  if (a === "audit") return { page: "audit" };
  return { page: "tenants" };
}

function SignIn({ onToken }: { onToken: (t: string) => void }) {
  const [token, setToken] = useState("");
  return (
    <div className="grid min-h-svh place-items-center p-6">
      <form
        className="w-full max-w-sm space-y-4 rounded-xl border bg-card p-6 shadow-sm"
        onSubmit={(e) => {
          e.preventDefault();
          onToken(token);
        }}
      >
        <div className="flex items-center gap-2.5">
          <Logo className="size-8" />
          <h1 className="font-heading text-xl font-extrabold">Operator console</h1>
        </div>
        <p className="text-sm text-muted-foreground">Paste an operator token. It's kept in this tab only and forgotten when you close it.</p>
        <div className="space-y-2">
          <Label htmlFor="op-token">Operator token</Label>
          <Input id="op-token" type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} required />
        </div>
        <Button type="submit" className="w-full" disabled={!token.trim()}>
          Sign in
        </Button>
      </form>
    </div>
  );
}

export function Console() {
  const [, setTick] = useState(0);
  const [client] = useState(() => makeConsoleClient({ onSignedOut: () => setTick((t) => t + 1) }));
  const [route, setRoute] = useState(() => parseConsoleHash(window.location.hash));
  useEffect(() => {
    const on = () => setRoute(parseConsoleHash(window.location.hash));
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  if (!client.signedIn())
    return (
      <SignIn
        onToken={(t) => {
          client.signIn(t);
          setTick((n) => n + 1);
        }}
      />
    );
  const nav = [
    { id: "tenants", label: "Tenants", href: "#/tenants", icon: BuildingIcon },
    { id: "templates", label: "Templates", href: "#/templates", icon: LayersIcon },
    { id: "audit", label: "Audit log", href: "#/audit", icon: ScrollTextIcon },
  ];
  const active = route.page === "tenant" ? "tenants" : route.page === "template" ? "templates" : route.page;
  return (
    <Shell
      title="mcp-forge"
      subtitle="Operator console"
      nav={nav}
      active={active}
      footer={
        <Button
          variant="ghost"
          size="sm"
          className="w-full justify-start"
          onClick={() => {
            client.signOut();
            setTick((t) => t + 1);
          }}
        >
          <LogOutIcon /> Forget token
        </Button>
      }
    >
      {route.page === "tenants" && <Tenants client={client} />}
      {route.page === "tenant" && <TenantPage key={route.slug} client={client} slug={route.slug} />}
      {route.page === "templates" && <Templates client={client} />}
      {route.page === "template" && <TemplatePage key={route.slug} client={client} slug={route.slug} />}
      {route.page === "audit" && <Audit client={client} />}
    </Shell>
  );
}
