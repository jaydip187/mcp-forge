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

/** CSS variables that recolour the portal; only `#rrggbb` values pass. */
export function brandStyle(b: Pick<PublicBranding, "primary_color" | "accent_color">): Record<string, string> {
  const out: Record<string, string> = {};
  if (b.primary_color && HEX.test(b.primary_color)) {
    out["--primary"] = b.primary_color;
    out["--sidebar-primary"] = b.primary_color;
  }
  if (b.accent_color && HEX.test(b.accent_color)) out["--ring"] = b.accent_color;
  return out;
}
