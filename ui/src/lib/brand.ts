/** Whose name, logo and colours the pages show. The hosted server puts the
 * operator's look in a tag on the page; without one it's mcp-forge's own,
 * which is how a self-hosted install stays as it is. */
import { useSyncExternalStore } from "react";

import { palette } from "./brandPalette";

export interface BrandLook {
  /** Empty when the server can't tell whose install this is. */
  name: string;
  /** The tenant whose page this is, when it shows the operator's look. */
  tenant: string | null;
  /** The name is someone's own: without a logo, its first letter is shown. */
  branded: boolean;
  logo: string | null;
  icon: string | null;
  picture: string | null;
  primary: string | null;
  theme: "choice" | "light" | "dark";
  /** Whose product "Powered by" names; no such line when null. */
  powered_by: string | null;
}

export const DEFAULT_LOOK: BrandLook = {
  name: "mcp-forge",
  tenant: null,
  branded: false,
  logo: null,
  icon: null,
  picture: null,
  primary: null,
  theme: "choice",
  powered_by: null,
};

/** The built-in picture has "mcp-forge" drawn on it: never beside a name. */
export function signInPicture(b: BrandLook, builtIn: string): string | null {
  return b.picture ?? (b.branded ? null : builtIn);
}

function read(): BrandLook | null {
  const tag = typeof document === "undefined" ? null : document.querySelector?.<HTMLMetaElement>('meta[name="forge-brand"]');
  try {
    const v = JSON.parse(tag?.content ?? "null") as Partial<BrandLook> | null;
    return typeof v?.name === "string" ? { ...DEFAULT_LOOK, ...v } : null;
  } catch {
    return null;
  }
}

let look = read();
const listeners = new Set<() => void>();

/** The look the server gave this page, if it did. */
export const pageBrand = (): BrandLook | null => look;

export const brand = (): BrandLook => look ?? DEFAULT_LOOK;

export function onBrand(fn: () => void): () => void {
  listeners.add(fn);
  return () => void listeners.delete(fn);
}

export const useBrand = (): BrandLook => useSyncExternalStore(onBrand, brand);

/** The rules the server also writes (`Brand::style` in `brand.rs`). */
function colors(primary: string | null): string {
  if (!primary) return "";
  return [":root", ".dark"]
    .map((at) => {
      const p = palette(primary, at === ".dark");
      return (
        `${at}{--primary:${p.primary};--primary-foreground:${p.on_primary};` +
        `--sidebar-primary:${p.primary};--sidebar-primary-foreground:${p.on_primary};` +
        `--brand:${p.link};--ring:${p.link};--sidebar-ring:${p.link};--brand-tint:${p.tint}}`
      );
    })
    .join("");
}

/** Shows a look that was just saved, without a reload. */
export function setBrand(b: BrandLook): void {
  look = b;
  document.title = b.name;
  const icon = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
  if (icon && b.icon) icon.href = b.icon;
  let style = document.getElementById("forge-brand-style");
  if (!style) {
    style = document.createElement("style");
    style.id = "forge-brand-style";
    document.head.append(style);
  }
  style.textContent = colors(b.primary);
  listeners.forEach((fn) => fn());
}
