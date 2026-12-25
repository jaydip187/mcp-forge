import { useState } from "react";

/** The project a picker shows. `seen` turns true once the list has it. */
export interface Pick {
  slug: string | null;
  seen: boolean;
}

export const NO_PICK: Pick = { slug: null, seen: false };

/**
 * The pick for a refreshed list: it stays on the project already shown, so
 * the next click can't land on another one that sorts before it.
 */
export function keepPick(pick: Pick, list: { slug: string }[]): Pick {
  if (list.some((p) => p.slug === pick.slug)) return pick.seen ? pick : { slug: pick.slug, seen: true };
  // Just added: the list doesn't have it yet.
  if (pick.slug !== null && !pick.seen) return pick;
  const first = list[0];
  return first ? { slug: first.slug, seen: true } : pick.slug === null ? pick : NO_PICK;
}

/** The project to show from `list`, and a way to pick another. */
export function usePick<T extends { slug: string }>(list: T[]): [T | undefined, (slug: string) => void] {
  const [pick, setPick] = useState(NO_PICK);
  const now = keepPick(pick, list);
  if (now !== pick) setPick(now);
  return [list.find((p) => p.slug === now.slug) ?? list[0], (slug) => setPick({ slug, seen: false })];
}

/** A project's name in a picker, with its slug when another has the same name. */
export function projectLabel(p: { slug: string; name: string }, list: { slug: string; name: string }[]): string {
  return list.some((x) => x.slug !== p.slug && x.name === p.name) ? `${p.name} (${p.slug})` : p.name;
}
