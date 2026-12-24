import { ConsoleError } from "@/console/client";
import { palette } from "@/lib/brandPalette";
import { IMAGE_KINDS, MAX_KIB, type BrandApi, type ImageKind, type Settings, type TextSettings } from "./client";

/** The page's fields. An image is a new file, `null` to remove the saved
 * one, or left out when it stays. */
export interface Draft {
  product_name: string;
  primary_color: string;
  theme: Settings["theme"];
  images: Partial<Record<ImageKind, File | null>>;
}

/** `page` is for what belongs to no field, such as no connection. */
export type Field = keyof TextSettings | ImageKind | "page";
export type Errors = Partial<Record<Field, string>>;

export const HEX = /^#[0-9a-f]{6}$/i;

export function draftOf(s: Settings): Draft {
  return { product_name: s.product_name ?? "", primary_color: s.primary_color ?? "", theme: s.theme, images: {} };
}

function textOf(d: Draft): TextSettings {
  return { product_name: d.product_name.trim() || null, primary_color: d.primary_color.trim().toLowerCase() || null, theme: d.theme };
}

const textChanged = (before: Settings, t: TextSettings) =>
  t.product_name !== before.product_name || t.primary_color !== before.primary_color || t.theme !== before.theme;

/** The images to send: removing one that isn't there is no change. */
const changedImages = (before: Settings, d: Draft) => IMAGE_KINDS.filter((k) => d.images[k] || (d.images[k] === null && before.images[k]));

export function isChanged(before: Settings, d: Draft): boolean {
  return changedImages(before, d).length > 0 || textChanged(before, textOf(d));
}

const TOO_BIG: Record<ImageKind, string> = {
  logo: "The logo must be at most 256 KiB.",
  icon: "The browser icon must be at most 64 KiB.",
  picture: "The sign-in picture must be at most 1 MiB.",
};

/** What a save with these refusals left out. The name, colour and theme are
 * sent together, so one refusal among them keeps all three back. */
export function unsaved(before: Settings, d: Draft, errors: Errors): Exclude<Field, "page">[] {
  const t = textOf(d);
  const text = (["product_name", "primary_color", "theme"] as const).filter((k) => t[k] !== before[k]);
  const refused = text.some((k) => errors[k]) ? text : [];
  return [...refused, ...IMAGE_KINDS.filter((k) => errors[k])];
}

/** Sends what changed, images first. What is refused is reported by field;
 * the rest stays saved. Anything but a refusal ends it. */
export async function save(before: Settings, after: Draft, api: BrandApi): Promise<{ saved: Settings; errors: Errors }> {
  let saved = before;
  const errors: Errors = {};
  const steps: { field: Field; send: () => Promise<Settings> }[] = changedImages(before, after).map((kind) => {
    const file = after.images[kind];
    // Not sent at all: a server that stops reading a big file cuts the
    // connection, and its answer may never arrive.
    if (file && file.size > MAX_KIB[kind] * 1024) errors[kind] = TOO_BIG[kind];
    return { field: kind, send: () => (file ? api.putImage(kind, file) : api.removeImage(kind)) };
  });
  const text = textOf(after);
  if (textChanged(before, text)) steps.push({ field: "product_name", send: () => api.saveSettings(text) });
  for (const { field, send } of steps) {
    if (errors[field]) continue;
    try {
      saved = await send();
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      if (!(e instanceof ConsoleError && e.status === 422)) {
        errors.page = message;
        break;
      }
      if (e.fields.length === 0) errors[field] = message;
      for (const f of e.fields) errors[f.field as Field] ??= f.message;
    }
  }
  return { saved, errors };
}

/** Says when links need another shade than the colour picked. */
export function colorNote(color: string, theme: Settings["theme"]): string | null {
  if (!HEX.test(color)) return null;
  const own = color.toLowerCase();
  const light = palette(own, false).link;
  const dark = theme === "light" ? own : palette(own, true).link;
  if (light !== own)
    return `Links use ${light}, a darker shade, so they can be read.${dark === own ? "" : ` On dark pages they use ${dark}, a lighter shade.`}`;
  return dark === own ? null : `On dark pages links use ${dark}, a lighter shade, so they can be read.`;
}
