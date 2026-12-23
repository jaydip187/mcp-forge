import { useEffect, useState } from "react";
import { toast } from "sonner";

import { PageHeader } from "@/components/PageHeader";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { siteBase } from "../client";
import { client, message, useLoad } from "../context";
import type { BrandLook } from "@/lib/brand";
import type { BrandingSettings, PublicBranding } from "../branding";
import { Loaded } from "./common";

const HEX = /^#[0-9a-fA-F]{6}$/;

function Colour({ id, label, value, inherited, hint, onChange }: { id: string; label: string; value: string; inherited?: string | null; hint?: string; onChange: (v: string) => void }) {
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      <div className="flex items-center gap-2">
        <input
          type="color"
          aria-label={`${label} picker`}
          value={HEX.test(value) ? value : (inherited ?? "#000000")}
          onChange={(e) => onChange(e.target.value)}
          className="h-9 w-12 cursor-pointer rounded-md border bg-transparent"
        />
        <Input id={id} placeholder={inherited ?? "#994520"} aria-describedby={hint && !value ? `${id}-hint` : undefined} value={value} onChange={(e) => onChange(e.target.value)} className="max-w-40 font-mono" />
      </div>
      {hint && !value && (
        <p id={`${id}-hint`} className="text-sm text-muted-foreground">
          {hint}
        </p>
      )}
    </div>
  );
}

/** The operator's look, when this workspace shows it. */
function useShared(): BrandLook | null {
  const [look, setLook] = useState<BrandLook | null>(null);
  useEffect(() => {
    fetch(`${siteBase()}/api/branding`, { credentials: "same-origin" })
      .then((r) => (r.ok ? (r.json() as Promise<PublicBranding>) : null))
      .then((b) => setLook(b?.effective.tenant ? b.effective : null))
      .catch(() => {});
  }, []);
  return look;
}

function Form({ initial, reload }: { initial: BrandingSettings; reload: () => void }) {
  const [name, setName] = useState(initial.product_name ?? "");
  const [primary, setPrimary] = useState(initial.primary_color ?? "");
  const [accent, setAccent] = useState(initial.accent_color ?? "");
  const [busy, setBusy] = useState(false);
  const shared = useShared();
  useEffect(() => {
    setName(initial.product_name ?? "");
    setPrimary(initial.primary_color ?? "");
    setAccent(initial.accent_color ?? "");
  }, [initial]);
  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      await client.send("PUT", "/branding", {
        product_name: name.trim() || null,
        primary_color: primary.trim() || null,
        accent_color: accent.trim() || null,
      });
      toast.success("Branding saved. Reload to see it everywhere.");
      reload();
    } catch (err) {
      toast.error(message(err));
    } finally {
      setBusy(false);
    }
  }
  async function upload(file: File | undefined) {
    if (!file) return;
    try {
      await client.send("PUT", "/branding/logo", file);
      toast.success("Logo saved");
      reload();
    } catch (err) {
      toast.error(message(err));
    }
  }
  async function removeLogo() {
    try {
      await client.send("DELETE", "/branding/logo");
      toast.success("Logo removed");
      reload();
    } catch (err) {
      toast.error(message(err));
    }
  }
  return (
    <div className="space-y-8">
      <form onSubmit={save} className="max-w-xl space-y-5">
        <div className="space-y-2">
          <Label htmlFor="product-name">Product name</Label>
          <Input id="product-name" maxLength={60} placeholder="Your workspace name" value={name} onChange={(e) => setName(e.target.value)} />
          <p className="text-sm text-muted-foreground">Shown in the portal and on sign-in and consent pages.</p>
        </div>
        <Colour id="primary" label="Primary colour" value={primary} inherited={shared?.primary} hint={shared ? `Not set: uses ${shared.name}'s look.` : undefined} onChange={setPrimary} />
        <Colour id="accent" label="Accent colour" value={accent} onChange={setAccent} />
        <Button type="submit" disabled={busy}>
          Save
        </Button>
      </form>
      <section className="max-w-xl space-y-3">
        <h2 className="font-heading text-lg font-semibold">Logo</h2>
        <p className="text-sm text-muted-foreground">PNG or WebP, at most 256 KiB.</p>
        {initial.has_logo && (
          <div className="flex items-center gap-3">
            <img src={`${siteBase()}/branding/logo?v=${Date.now()}`} alt="Current logo" className="h-12 w-auto rounded border p-1" />
            <Button variant="outline" size="sm" onClick={removeLogo}>
              Remove
            </Button>
          </div>
        )}
        <Input type="file" accept="image/png,image/webp" aria-label="Upload logo" onChange={(e) => upload(e.target.files?.[0])} />
      </section>
    </div>
  );
}

export function Branding() {
  const { data, error, reload } = useLoad<BrandingSettings>("/branding");
  return (
    <>
      <PageHeader title="Branding" description="Your name, colours and logo on the portal and the pages people sign in and approve apps on." />
      <Loaded data={data} error={error}>
        {(b) => <Form initial={b} reload={reload} />}
      </Loaded>
    </>
  );
}
