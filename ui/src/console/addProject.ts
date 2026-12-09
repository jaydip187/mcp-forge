import { slugify } from "@/lib/template";

export interface ProjectForm {
  name: string;
  slug: string;
  source: "empty" | "bundle" | "template";
  bundle: string;
  template: string;
}

export const EMPTY_BUNDLE = "version: 1\ntools: []\n";

/** The server's rules (slug `[a-z0-9]+(-[a-z0-9]+)*`, at most 64), so mistakes show before sending. */
export function projectErrors(
  f: ProjectForm,
  taken: string[],
): Partial<Record<"name" | "slug" | "bundle" | "template", string>> {
  const e: Partial<Record<"name" | "slug" | "bundle" | "template", string>> =
    {};
  if (!f.name.trim()) e.name = "Give the project a name.";
  else if (f.name.trim().length > 200) e.name = "At most 200 characters.";
  if (!f.slug) e.slug = "Required.";
  else if (f.slug.length > 64 || !/^[a-z0-9]+(-[a-z0-9]+)*$/.test(f.slug))
    e.slug = "Lower-case letters, digits and single dashes, at most 64.";
  else if (taken.includes(f.slug))
    e.slug = "This tenant already has a project with that address name.";
  if (f.source === "bundle" && !f.bundle.trim())
    e.bundle = "Paste the bundle (YAML or JSON).";
  if (f.source === "template" && !f.template) e.template = "Pick a template.";
  return e;
}

export function projectBody(f: ProjectForm) {
  const base = { slug: f.slug, name: f.name.trim() };
  if (f.source === "template") return { ...base, template: f.template };
  return { ...base, bundle: f.source === "bundle" ? f.bundle : EMPTY_BUNDLE };
}

export const suggestSlug = (name: string) => slugify(name);
