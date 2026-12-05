/** A staged template's rollout stage, as `GET /templates/{t}/rollout` reports it. */
export interface RolloutStage {
  canaries: string[];
  percent: number;
  promoted_version: number | null;
  phase: "canary" | "everyone" | string;
}

/** One line on who gets the latest version. */
export function stageLine(s: RolloutStage): string {
  if (s.phase === "everyone") return `Staged: v${s.promoted_version} promoted to everyone`;
  const who = [s.canaries.join(", "), s.percent > 0 ? `${s.percent}% of other tenants` : ""].filter(Boolean).join(" and ");
  return `Staged: ${who || "nobody"} first; the rest wait for Promote`;
}
