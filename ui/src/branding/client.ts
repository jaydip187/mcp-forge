import { ConsoleError, type ConsoleClient } from "@/console/client";
import { DEFAULT_LOOK, type BrandLook } from "@/lib/brand";
import { authHeaders, NOT_JSON_MESSAGE } from "@/lib/target";

export const IMAGE_KINDS = ["logo", "icon", "picture"] as const;
export type ImageKind = (typeof IMAGE_KINDS)[number];

/** The largest files the server takes, in KiB (`BrandImage::max_bytes`). */
export const MAX_KIB: Record<ImageKind, number> = { logo: 256, icon: 64, picture: 1024 };

export interface SavedImage {
  url: string;
  content_type: string;
  width: number;
  height: number;
  size: number;
  version: string;
}

export interface TextSettings {
  product_name: string | null;
  primary_color: string | null;
  theme: BrandLook["theme"];
}

/** What `GET /operator/v1/branding` and every change answer. */
export interface Settings extends TextSettings {
  images: Record<ImageKind, SavedImage | null>;
}

export interface BrandApi {
  load(): Promise<Settings>;
  saveSettings(s: TextSettings): Promise<Settings>;
  putImage(kind: ImageKind, file: File): Promise<Settings>;
  removeImage(kind: ImageKind): Promise<Settings>;
  reset(): Promise<Settings>;
}

type Fetch = (url: string, init?: RequestInit) => Promise<Response>;

export function brandApi(client: ConsoleClient, doFetch: Fetch = (u, i) => fetch(u, i)): BrandApi {
  /** The console client sends JSON; an image goes as it is. */
  async function putImage(kind: ImageKind, file: File): Promise<Settings> {
    const auth = authHeaders("operator");
    const r = await doFetch(`/operator/v1/branding/${kind}`, {
      method: "PUT",
      headers: { ...auth.headers, accept: "application/json", "content-type": file.type || "application/octet-stream" },
      body: file,
      credentials: auth.credentials,
    });
    const data: unknown = await r.json().catch(() => null);
    if (r.ok && data) return data as Settings;
    if (r.ok) throw new ConsoleError(r.status, "not_json", NOT_JSON_MESSAGE);
    // The console client takes an ended session from here.
    if (r.status === 401) await client.get("/branding").catch(() => {});
    const err = (data as { error?: { code?: string; message?: string; fields?: { field: string; message: string }[] } } | null)?.error;
    throw new ConsoleError(r.status, err?.code ?? "error", err?.message ?? `Request failed (${r.status})`, err?.fields ?? []);
  }
  return {
    load: () => client.get("/branding"),
    saveSettings: (s) => client.send("PUT", "/branding", s),
    putImage,
    removeImage: (kind) => client.send("DELETE", `/branding/${kind}`),
    reset: () => client.send("DELETE", "/branding"),
  };
}

/** The look of the operator's own pages, as the server works it out
 * (`Brand::look` in `brand.rs`). */
export function lookOf({ product_name, primary_color, theme, images }: Settings): BrandLook {
  const { icon, logo, picture } = images;
  const square = logo && logo.width === logo.height ? logo : null;
  // The server draws the rest; the query only makes the browser ask again.
  const drawn = `/brand/icon?v=${encodeURIComponent(`${product_name ?? ""}${primary_color ?? ""}`)}`;
  return {
    ...DEFAULT_LOOK,
    name: product_name ?? DEFAULT_LOOK.name,
    branded: product_name !== null,
    logo: logo?.url ?? null,
    icon: (icon ?? square)?.url ?? drawn,
    picture: picture?.url ?? null,
    primary: primary_color,
    theme,
  };
}
