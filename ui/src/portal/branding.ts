import type { BrandLook } from "@/lib/brand";

/** What a tenant host says about its look (`GET {base}/api/branding`). */
export interface PublicBranding {
  name: string;
  product_name: string | null;
  primary_color: string | null;
  accent_color: string | null;
  hide_powered_by: boolean;
  logo_url: string | null;
  /** The look to show: the tenant's own, or the operator's. */
  effective: BrandLook;
}

/** The admin's view of the settings (`/portal/api/branding`). */
export interface BrandingSettings {
  product_name: string | null;
  primary_color: string | null;
  accent_color: string | null;
  hide_powered_by: boolean;
  has_logo: boolean;
}

const HEX = /^#[0-9a-fA-F]{6}$/;

const LIGHT_TEXT = "#ffffff";
const DARK_TEXT = "#1b1500";

/** WCAG relative luminance of `#rrggbb`. */
function luminance(hex: string): number {
  const channel = (i: number) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(1) + 0.7152 * channel(3) + 0.0722 * channel(5);
}

/** Whichever text colour reads better on `bg`. */
function textOn(bg: string): string {
  const l = luminance(bg);
  const onLight = 1.05 / (l + 0.05);
  const onDark = (l + 0.05) / (luminance(DARK_TEXT) + 0.05);
  return onLight >= onDark ? LIGHT_TEXT : DARK_TEXT;
}

/** Contrast of `fg` on the page background of the light or dark theme. */
function contrastOnPage(fg: string, dark: boolean): number {
  const l = luminance(fg);
  const page = luminance(dark ? "#171815" : "#fcfaf6");
  return (Math.max(l, page) + 0.05) / (Math.min(l, page) + 0.05);
}

/**
 * CSS variables that recolour the portal; only `#rrggbb` values pass.
 * They're set inline on <html>, so they beat the theme: links, the active nav
 * bar and focus rings only take a brand colour that shows on the current
 * theme's page (3:1, the WCAG minimum for non-text). Re-run on theme change.
 */
export function brandStyle(b: Pick<PublicBranding, "primary_color" | "accent_color">, dark = false): Record<string, string> {
  const out: Record<string, string> = {};
  const shows = (c: string) => contrastOnPage(c, dark) >= 3;
  if (b.primary_color && HEX.test(b.primary_color)) {
    out["--primary"] = b.primary_color;
    out["--sidebar-primary"] = b.primary_color;
    out["--primary-foreground"] = textOn(b.primary_color);
    out["--sidebar-primary-foreground"] = textOn(b.primary_color);
    if (shows(b.primary_color)) {
      out["--brand"] = b.primary_color;
      out["--ring"] = b.primary_color;
    }
  }
  if (b.accent_color && HEX.test(b.accent_color)) {
    out["--brand-2"] = b.accent_color;
    if (shows(b.accent_color)) out["--ring"] = b.accent_color;
  }
  return out;
}

/** The tab title: the name shown, after the tenant's when it's the operator's. */
export function pageTitle(look: Pick<BrandLook, "name" | "tenant"> | null, tenantName: string | null): string {
  if (look?.tenant) return `${look.tenant} · ${look.name}`;
  return look?.name || tenantName || "Workspace";
}
