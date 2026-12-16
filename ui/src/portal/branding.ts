/** What a tenant host says about its look (`GET {base}/api/branding`). */
export interface PublicBranding {
  name: string;
  product_name: string | null;
  primary_color: string | null;
  accent_color: string | null;
  hide_powered_by: boolean;
  logo_url: string | null;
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

/** CSS variables that recolour the portal; only `#rrggbb` values pass. */
export function brandStyle(b: Pick<PublicBranding, "primary_color" | "accent_color">): Record<string, string> {
  const out: Record<string, string> = {};
  if (b.primary_color && HEX.test(b.primary_color)) {
    out["--primary"] = b.primary_color;
    out["--sidebar-primary"] = b.primary_color;
    out["--primary-foreground"] = textOn(b.primary_color);
    out["--sidebar-primary-foreground"] = textOn(b.primary_color);
    // Links, the active nav bar and focus rings take the brand too, unless
    // it's so pale they would vanish on white.
    if (luminance(b.primary_color) <= 0.85) {
      out["--brand"] = b.primary_color;
      out["--ring"] = b.primary_color;
    }
  }
  if (b.accent_color && HEX.test(b.accent_color)) {
    out["--brand-2"] = b.accent_color;
    out["--ring"] = b.accent_color;
  }
  return out;
}

/** The tab title: the product name, else the workspace's own name. */
export function pageTitle(brand: { product_name: string | null } | null, tenantName: string | null): string {
  return brand?.product_name || tenantName || "Workspace";
}
