import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";

import heroStack from "@/components/auth/hero-stack.png";
import { Logo } from "@/components/Logo";
import { Segmented } from "@/components/Segmented";
import { signInPicture, type BrandLook } from "@/lib/brand";
import { palette } from "@/lib/brandPalette";
import { onThemeChange } from "@/lib/theme";
import { cn } from "@/lib/utils";

/** The drawn page's size; it is scaled to the room there is. */
const WIDTH = 920;
const HEIGHT = 690;

/** The page's colours without a brand (`index.css`), so a light page can
 * be drawn on a dark one. */
const GROUND = {
  light: {
    "--background": "#fcfaf6", "--foreground": "#24241e", "--card": "#f4f1eb", "--muted-foreground": "#595a51", "--faint": "#65665c",
    "--border": "#ddd9d1", "--input": "#c9c4b9", "--sidebar": "#f4f1eb", "--accent": "#eae5dd", "--success": "oklch(0.52 0.12 150)",
    "--primary": "#994520", "--primary-foreground": "#fffaf6", "--brand": "#994520", "--brand-tint": "#f6e7db",
  },
  dark: {
    "--background": "#171815", "--foreground": "#f4f1e9", "--card": "#1c1d19", "--muted-foreground": "#b4b5af", "--faint": "#a3a499",
    "--border": "#393a36", "--input": "#484943", "--sidebar": "#1c1d19", "--accent": "#30312b", "--success": "oklch(0.72 0.13 150)",
    "--primary": "#ff9967", "--primary-foreground": "#211b17", "--brand": "#ff9967", "--brand-tint": "#382d25",
  },
} as const;

function colors(primary: string | null, dark: boolean): CSSProperties {
  const ground = GROUND[dark ? "dark" : "light"];
  const p = primary && palette(primary, dark);
  const own = p ? { "--primary": p.primary, "--primary-foreground": p.on_primary, "--brand": p.link, "--brand-tint": p.tint } : {};
  return { ...ground, ...own } as Record<string, string>;
}

const isDark = () => document.documentElement.classList.contains("dark");

function usePageIsDark(): boolean {
  const [dark, setDark] = useState(isDark);
  useEffect(() => onThemeChange(() => setDark(isDark())), []);
  return dark;
}

const TABS = [
  { value: "sign-in", label: "Sign-in" },
  { value: "dashboard", label: "Dashboard" },
  { value: "portal", label: "Portal" },
] as const;
type Tab = (typeof TABS)[number]["value"];

const TENANT = "Acme Logistics";

/** The three places people see the brand, with sample content. */
export function Preview({ look }: { look: BrandLook }) {
  const [tab, setTab] = useState<Tab>("sign-in");
  const box = useRef<HTMLDivElement>(null);
  const [scale, setScale] = useState(0.5);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const fit = () => setScale(el.clientWidth / WIDTH);
    fit();
    const watch = new ResizeObserver(fit);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  const pageDark = usePageIsDark();
  // Sign-in pages are always light.
  const dark = tab !== "sign-in" && (look.theme === "choice" ? pageDark : look.theme === "dark");
  // Without a product name a tenant's pages keep its own.
  const portal: BrandLook = look.branded ? look : { ...look, name: TENANT };
  const title = { "sign-in": `Sign in · ${look.name}`, dashboard: look.name, portal: look.branded ? `${TENANT} · ${look.name}` : TENANT }[tab];
  return (
    <section aria-labelledby="preview-title" className="min-w-0 space-y-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <h2 id="preview-title" className="text-base font-semibold">
          Preview
        </h2>
        <Segmented label="Page to preview" options={TABS.map((t) => ({ ...t }))} value={tab} onChange={setTab} />
      </div>
      <p className="sr-only">A picture of the {TABS.find((t) => t.value === tab)!.label.toLowerCase()} page with your name, logo and colour. It follows the fields before you save.</p>
      <div aria-hidden="true" inert className="overflow-hidden rounded-lg border">
        <div className="flex bg-accent px-3 pt-2">
          <span className="flex min-w-0 items-center gap-2 rounded-t-md bg-background px-3 py-1.5 text-xs">
            {look.icon ? <img src={look.icon} alt="" className="size-4 shrink-0 object-contain" /> : <Logo look={{ ...look, logo: null }} className="size-4" />}
            <span className="truncate">{title}</span>
          </span>
        </div>
        <div ref={box} className="relative overflow-hidden" style={{ height: scale * HEIGHT }}>
          <div
            className="absolute top-0 left-0 origin-top-left bg-background text-foreground"
            style={{ ...colors(look.primary, dark), width: WIDTH, height: HEIGHT, transform: `scale(${scale})` }}
          >
            {tab === "sign-in" && <SignIn look={look} />}
            {tab === "dashboard" && <Dashboard look={look} />}
            {tab === "portal" && <Portal look={portal} tenant={look.branded ? TENANT : "maya-acme"} />}
          </div>
        </div>
      </div>
    </section>
  );
}

const Fill = ({ children, className }: { children: ReactNode; className?: string }) => (
  <span className={cn("grid place-items-center rounded-lg bg-primary font-semibold text-primary-foreground", className)}>{children}</span>
);

function SignIn({ look }: { look: BrandLook }) {
  const picture = signInPicture(look, heroStack);
  return (
    <div className="grid h-full grid-cols-2 text-[15px]">
      <div className="flex min-w-0 flex-col px-14 py-8">
        <p className="flex items-center gap-2.5 font-semibold tracking-tight">
          <Logo look={look} className="size-[30px]" />
          <span className="min-w-0 wrap-anywhere">{look.name}</span>
        </p>
        <div className="my-auto space-y-4">
          <p className="text-[28px] leading-tight font-semibold tracking-[-0.03em]">Sign in</p>
          <p className="text-muted-foreground">Use the username your administrator gave you.</p>
          {[["Username", "maya-acme"], ["Password", "••••••••••••"]].map(([label, value]) => (
            <div key={label} className="space-y-1.5">
              <p className="text-sm font-medium">{label}</p>
              <p className="flex h-11 items-center rounded-lg border border-input bg-white px-3">{value}</p>
            </div>
          ))}
          <Fill className="h-11">Sign in</Fill>
          <p className="text-sm font-medium text-brand">Forgot your password?</p>
        </div>
      </div>
      <div className="flex min-w-0 flex-col bg-brand-tint px-10 py-7">
        <div className="grid min-h-0 flex-1 place-items-center">{picture && <img src={picture} alt="" className="max-h-[414px] max-w-[310px] object-contain" />}</div>
        <div className="grid grid-cols-2 gap-5 text-[12.5px] leading-normal">
          <p>
            <b className="block font-semibold">New here?</b>Your administrator sends you a link to set your password.
          </p>
          <p>
            <b className="block font-semibold">Which username?</b>It usually ends with your organization's short name.
          </p>
        </div>
      </div>
    </div>
  );
}

function Frame({ look, under, groups, active, foot, children }: { look: BrandLook; under: string; groups: [string, string[]][]; active: string; foot: ReactNode; children: ReactNode }) {
  return (
    <div className="grid h-full grid-cols-[220px_minmax(0,1fr)] text-sm">
      <div className="flex min-w-0 flex-col border-r bg-sidebar px-3 py-3.5">
        <p className="flex items-center gap-2.5 px-1 pb-3">
          <Logo look={look} className="size-7" />
          <span className="min-w-0">
            <b className="block truncate font-semibold tracking-tight">{look.name}</b>
            <span className="block truncate text-xs text-muted-foreground">{under}</span>
          </span>
        </p>
        {groups.map(([name, links]) => (
          <div key={name}>
            {name && <p className="px-2 pt-3 pb-1 text-xs text-faint">{name}</p>}
            {links.map((l) => (
              <p key={l} className={cn("relative flex h-8 items-center rounded-md px-2", l === active && "bg-brand-tint font-medium text-brand before:absolute before:inset-y-[7px] before:-left-2 before:w-[3px] before:rounded-full before:bg-brand")}>
                {l}
              </p>
            ))}
          </div>
        ))}
        <div className="mt-auto space-y-1.5 border-t px-2 pt-2.5 text-xs text-muted-foreground">{foot}</div>
      </div>
      <div className="min-w-0">
        <p className="flex h-[52px] items-center border-b px-6 font-medium">{active}</p>
        <div className="p-6">{children}</div>
      </div>
    </div>
  );
}

const Rows = ({ rows }: { rows: [string, string, ReactNode][] }) => (
  <div className="rounded-lg border bg-card px-4">
    {rows.map(([name, address, end]) => (
      <div key={name} className="flex items-center justify-between gap-3 border-t py-3 first:border-t-0">
        <p className="min-w-0">
          <b className="block font-medium">{name}</b>
          <span className="font-mono text-xs text-muted-foreground">{address}</span>
        </p>
        {end}
      </div>
    ))}
  </div>
);

function Dashboard({ look }: { look: BrandLook }) {
  const on = <span className="text-xs text-success">Active</span>;
  return (
    <Frame
      look={look}
      under="Operator workspace"
      groups={[["Projects", ["All projects", "Templates", "Approvals"]], ["Administration", ["Tenants", "Branding", "Audit log", "Settings"]]]}
      active="Tenants"
      foot={
        <>
          <p className="font-medium text-foreground">dana</p>
          <p>Sign out</p>
        </>
      }
    >
      <p className="text-3xl font-semibold tracking-tight">Tenants</p>
      <p className="mt-1.5 text-muted-foreground">Everyone you provide MCP servers to.</p>
      <Fill className="my-5 h-[34px] w-fit px-3.5">New tenant</Fill>
      <Rows rows={[[TENANT, "/t/acme/", on], ["Northwind Foods", "/t/northwind/", on], ["Bluebird Travel", "/t/bluebird/", on]]} />
    </Frame>
  );
}

function Portal({ look, tenant }: { look: BrandLook; tenant: string }) {
  return (
    <Frame
      look={look}
      under={tenant}
      groups={[["", ["Overview", "MCP servers", "Approvals", "Connections", "My keys", "Connect", "Connected apps"]]]}
      active="Overview"
      foot={
        <>
          {look.branded && (
            <p>
              Signed in as <b className="font-medium text-foreground">maya-acme</b>
            </p>
          )}
          <p>Change password</p>
          <p>Sign out</p>
        </>
      }
    >
      <p className="text-3xl font-semibold tracking-tight">Overview</p>
      <p className="mt-1.5 text-muted-foreground">Your MCP servers and what is waiting for you.</p>
      <div className="my-6 grid grid-cols-3 gap-3">
        {[["MCP servers", 2], ["Connected apps", 3], ["Waiting for approval", 1]].map(([label, n]) => (
          <p key={label} className="rounded-lg border bg-card px-4 py-3.5 text-muted-foreground">
            {label}
            <b className="block text-[22px] font-semibold text-foreground">{n}</b>
          </p>
        ))}
      </div>
      <Rows
        rows={["Shipments", "Invoices"].map((n) => [n, `/t/acme/mcp/${n.toLowerCase()}`, <Fill key={n} className="h-8 px-3.5">Connect</Fill>])}
      />
      <p className="mt-4 text-muted-foreground">
        New here? <span className="font-medium text-brand">See how to connect an app</span>
      </p>
    </Frame>
  );
}
