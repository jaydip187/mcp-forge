import { useEffect, useMemo, useState } from "react";
import { toast } from "sonner";

import { ErrorBanner } from "@/components/ErrorBanner";
import { Logo } from "@/components/Logo";
import { PageHeader } from "@/components/PageHeader";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import type { ConsoleClient } from "@/console/client";
import { errText } from "@/console/useOp";
import { setBrand, type BrandLook } from "@/lib/brand";
import { palette } from "@/lib/brandPalette";
import { useLeaveGuard } from "@/lib/leaveGuard";
import { brandApi, lookOf, type BrandApi, type ImageKind, type Settings } from "./client";
import { ImageField, useShown } from "./ImageField";
import { Preview } from "./Preview";
import { colorNote, draftOf, HEX, isChanged, save, type Draft, type Errors, type Field } from "./save";

const THEMES: { value: Settings["theme"]; label: string }[] = [
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
  { value: "choice", label: "Each person's choice" },
];

const NAMES: Record<Exclude<Field, "page">, string> = {
  product_name: "product name",
  logo: "logo",
  icon: "browser icon",
  picture: "sign-in picture",
  primary_color: "main colour",
  theme: "light or dark setting",
};

/** The install's own name and look (hosted, `branding:write`). */
export function BrandingPage({ client }: { client: ConsoleClient }) {
  const api = useMemo(() => brandApi(client), [client]);
  const [saved, setSaved] = useState<Settings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let live = true;
    api
      .load()
      .then((s) => live && (setSaved(s), setError(null)))
      .catch((e: unknown) => live && setError(errText(e)));
    return () => {
      live = false;
    };
  }, [api, tick]);
  return (
    <div className="space-y-6">
      <PageHeader title="Branding" description="Your name and look on sign-in pages, this dashboard, tenant portals and in AI apps. A tenant with its own branding keeps it." />
      {!saved && (error ? <ErrorBanner error={error} onRetry={() => setTick((t) => t + 1)} /> : <Skeleton className="h-96 w-full" aria-label="Loading" />)}
      {saved && <Editor api={api} saved={saved} onSaved={setSaved} />}
    </div>
  );
}

function Editor({ api, saved, onSaved }: { api: BrandApi; saved: Settings; onSaved: (s: Settings) => void }) {
  const [draft, setDraft] = useState<Draft>(() => draftOf(saved));
  const [errors, setErrors] = useState<Errors>({});
  const [busy, setBusy] = useState(false);
  const [resetting, setResetting] = useState(false);
  const dirty = isChanged(saved, draft);
  const guard = useLeaveGuard(dirty);

  const logo = useShown(draft.images.logo, saved.images.logo);
  const icon = useShown(draft.images.icon, saved.images.icon);
  const picture = useShown(draft.images.picture, saved.images.picture);
  const name = draft.product_name.trim();
  const color = draft.primary_color.trim();
  const square = logo?.width && logo.width === logo.height ? logo : null;
  const look: BrandLook = {
    ...lookOf({ ...saved, product_name: name || null, primary_color: HEX.test(color) ? color.toLowerCase() : null, theme: draft.theme }),
    // An unread file counts as none.
    logo: logo?.url || null,
    icon: (icon ?? square)?.url || null,
    picture: picture?.url || null,
  };
  const note = colorNote(color, draft.theme);
  const isSet = !!saved.product_name || !!saved.primary_color || saved.theme !== "choice" || Object.values(saved.images).some(Boolean);

  function change(over: Partial<Omit<Draft, "images">>, field: Field) {
    setDraft((d) => ({ ...d, ...over }));
    setErrors((e) => ({ ...e, [field]: undefined }));
  }
  function setImage(kind: ImageKind, file: File | null | undefined) {
    setDraft((d) => ({ ...d, images: { ...d.images, [kind]: file } }));
    setErrors((e) => ({ ...e, [kind]: undefined }));
  }
  const image = (kind: ImageKind) => ({
    id: `brand-${kind}`,
    file: draft.images[kind],
    saved: saved.images[kind],
    error: errors[kind],
    disabled: busy,
    onChange: (f: File | null | undefined) => setImage(kind, f),
  });

  function show(now: Settings) {
    onSaved(now);
    setBrand(lookOf(now));
  }

  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if (busy || !dirty) return;
    setBusy(true);
    const { saved: now, errors: failed } = await save(saved, draft, api);
    setBusy(false);
    setErrors(failed);
    if (now !== saved) show(now);
    // What was refused, or never sent, stays to be put right.
    const textFailed = !!(failed.product_name || failed.primary_color || failed.theme || failed.page);
    setDraft((d) => {
      const kept: Draft["images"] = {};
      for (const kind of ["logo", "icon", "picture"] as const) {
        const f = d.images[kind];
        const done = now.images[kind]?.version !== saved.images[kind]?.version;
        if (f !== undefined && (failed[kind] || (failed.page && !done))) kept[kind] = f;
      }
      return { ...(textFailed ? d : draftOf(now)), images: kept };
    });
    const parts = (Object.keys(NAMES) as (keyof typeof NAMES)[]).filter((k) => failed[k]).map((k) => NAMES[k]);
    if (failed.page) toast.error(now === saved ? "Nothing was saved." : "Only part of it was saved.");
    else if (parts.length > 0) toast.error(`${now === saved ? "Not saved" : "Saved, except"}: ${parts.join(", ")}.`);
    else toast.success("Saved. Other servers follow within a minute.");
  }

  async function reset() {
    setBusy(true);
    try {
      const now = await api.reset();
      setDraft(draftOf(now));
      setErrors({});
      show(now);
      setResetting(false);
      toast.success("Reset. Other servers follow within a minute.");
    } catch (e) {
      toast.error(errText(e));
    } finally {
      setBusy(false);
    }
  }

  const letter = <Logo look={{ ...look, logo: null }} className="size-10" />;
  return (
    <div className="@container/branding">
      <div className="grid items-start gap-8 @min-[52rem]/branding:grid-cols-[minmax(0,1fr)_minmax(0,1.02fr)] @min-[52rem]/branding:gap-9">
        <form onSubmit={submit} className="min-w-0 space-y-6" noValidate>
          <div className="grid gap-1.5">
            <Label htmlFor="brand-name">Product name</Label>
            <Input
              id="brand-name"
              maxLength={60}
              autoComplete="off"
              value={draft.product_name}
              aria-invalid={errors.product_name ? true : undefined}
              aria-describedby={errors.product_name ? "brand-name-error" : "brand-name-hint"}
              onChange={(e) => change({ product_name: e.target.value }, "product_name")}
            />
            <Problem id="brand-name-error" text={errors.product_name} />
            <p id="brand-name-hint" className="text-xs leading-relaxed text-muted-foreground">
              {name ? "Shown everywhere people see a name, including Claude and ChatGPT." : "Add a product name to remove mcp-forge everywhere."}
            </p>
          </div>
          <ImageField {...image("logo")} label="Logo" hint="PNG or WebP, at most 256 KiB, 32 to 2048 pixels each side." shown={logo} empty={letter} emptyText={name ? "Using the first letter of the name" : "Using the mcp-forge mark"} />
          <ImageField
            {...image("icon")}
            label="Browser icon"
            hint="Square PNG or WebP, 32 to 512 pixels, at most 64 KiB."
            shown={icon}
            empty={square ? <img src={square.url} alt="" className="size-6 object-contain" /> : <Logo look={{ ...look, logo: null }} />}
            emptyText={square ? "Using your logo" : name ? "Using the first letter of the name" : "Using the mcp-forge mark"}
          />
          <ImageField
            {...image("picture")}
            label="Sign-in picture"
            hint="PNG or WebP, 300 to 2400 pixels each side, at most 1 MiB. Not shown on phones, so don't put important text in it."
            shown={picture}
            ground={palette(HEX.test(color) ? color : "#994520", false).tint}
            empty={null}
            emptyText={name ? "No picture" : "Using the built-in picture"}
          />
          <div className="grid gap-1.5">
            <Label htmlFor="brand-color">Main colour</Label>
            <div className="flex items-center gap-2">
              <input
                type="color"
                aria-label="Pick the main colour"
                value={HEX.test(color) ? color.toLowerCase() : "#994520"}
                onChange={(e) => change({ primary_color: e.target.value }, "primary_color")}
                className="h-[34px] w-12 shrink-0 cursor-pointer rounded-md border border-input bg-background p-0.5 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
              />
              <Input
                id="brand-color"
                placeholder="#994520"
                autoComplete="off"
                spellCheck={false}
                value={draft.primary_color}
                aria-invalid={errors.primary_color ? true : undefined}
                aria-describedby={errors.primary_color ? "brand-color-error" : note ? "brand-color-note" : undefined}
                onChange={(e) => change({ primary_color: e.target.value }, "primary_color")}
                className="max-w-36 font-mono"
              />
            </div>
            <Problem id="brand-color-error" text={errors.primary_color} />
            {note && (
              <p id="brand-color-note" className="text-xs leading-relaxed text-muted-foreground">
                {note}
              </p>
            )}
          </div>
          <fieldset className="grid gap-2">
            <legend className="mb-1.5 text-sm font-medium">Light or dark</legend>
            {THEMES.map((t) => (
              <label key={t.value} className="flex w-fit items-center gap-2 text-sm">
                <input
                  type="radio"
                  name="brand-theme"
                  value={t.value}
                  checked={draft.theme === t.value}
                  onChange={() => change({ theme: t.value }, "theme")}
                  className="size-4 accent-brand focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
                />
                {t.label}
              </label>
            ))}
            <p className="text-xs leading-relaxed text-muted-foreground">For the dashboard and portals. Sign-in pages are always light.</p>
          </fieldset>
          <div className="space-y-3 border-t pt-4">
            <Problem id="brand-page-error" text={errors.page} />
            <div className="flex flex-wrap items-center gap-2.5">
              <Button type="submit" disabled={busy || !dirty}>
                {busy ? "Saving…" : "Save changes"}
              </Button>
              <Button type="button" variant="ghost" disabled={busy || !isSet} onClick={() => setResetting(true)}>
                Reset to default
              </Button>
            </div>
          </div>
        </form>
        <div className="min-w-0 @min-[52rem]/branding:sticky @min-[52rem]/branding:top-20">
          <Preview look={look} />
        </div>
      </div>
      <Dialog open={resetting} onOpenChange={(o) => !busy && setResetting(o)}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Go back to mcp-forge's name and look?</DialogTitle>
            <DialogDescription>
              This removes the name, logo, browser icon, sign-in picture, colour and light/dark setting. Tenants with their own branding keep it. The images can't be brought back.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" disabled={busy} onClick={() => setResetting(false)}>
              Cancel
            </Button>
            <Button variant="destructive" disabled={busy} onClick={() => void reset()}>
              Reset to default
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <Dialog open={guard.leaving !== null} onOpenChange={(o) => !o && guard.stay()}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Leave without saving?</DialogTitle>
            <DialogDescription>Your changes on this page haven't been saved.</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={guard.stay}>
              Keep editing
            </Button>
            <Button variant="destructive" onClick={guard.leave}>
              Leave
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

function Problem({ id, text }: { id: string; text?: string }) {
  return text ? (
    <p id={id} role="alert" className="text-xs text-destructive">
      {text}
    </p>
  ) : null;
}
