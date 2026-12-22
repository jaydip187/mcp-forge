import { slugify } from "@/lib/template";
import type { SharedChoice } from "@/types";

export interface ProjectForm {
  name: string;
  slug: string;
  source: "empty" | "bundle" | "template" | "existing";
  bundle: string;
  template: string;
  /** The shared project, and the release of it the operator reviewed. */
  sourceId: string;
  version: number | null;
}

export const EMPTY_BUNDLE = "version: 1\ntools: []\n";

type Field = "name" | "slug" | "bundle" | "template" | "sourceId";

/** The server's rules (slug `[a-z0-9]+(-[a-z0-9]+)*`, at most 64), so mistakes show before sending. */
export function projectErrors(
  f: ProjectForm,
  taken: string[],
): Partial<Record<Field, string>> {
  const e: Partial<Record<Field, string>> = {};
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
  if (f.source === "existing" && (!f.sourceId || f.version === null))
    e.sourceId = "Pick a project.";
  return e;
}

export function projectBody(f: ProjectForm) {
  const base = { slug: f.slug, name: f.name.trim() };
  if (f.source === "template") return { ...base, template: f.template };
  return { ...base, bundle: f.source === "bundle" ? f.bundle : EMPTY_BUNDLE };
}

export function assignmentBody(f: ProjectForm): {
  source_id: string;
  version: number;
  name: string;
  slug: string;
} {
  if (f.version === null) throw new Error("no version was reviewed");
  return {
    source_id: f.sourceId,
    version: f.version,
    name: f.name.trim(),
    slug: f.slug,
  };
}

/** Why a shared project can't be added to this tenant, or null. */
export function choiceProblem(p: SharedChoice): string | null {
  if (p.assigned) return "already added";
  if (p.version === null) return "publish it first";
  return null;
}

export const suggestSlug = (name: string) => slugify(name);
