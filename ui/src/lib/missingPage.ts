import { createContext, useContext, useEffect, useState } from "react";

import { loadFailureKind } from "./errors";
import { parseConsoleHash } from "./nav";
import { parseRoute } from "./router";
import { targetGeneration } from "./target";

export function missingPage(status: number, started: number, current: number): boolean {
  return status === 404 && started === current;
}

export function recoveryHref(previous: string | null): string {
  if (!previous?.startsWith("#/")) return "/";
  if (parseRoute(previous).name === "notFound" && parseConsoleHash(previous).page === "notFound") return "/";
  return previous;
}

/** Only the current signed-in app can supply a recovery link. */
export const DashboardHistory = createContext<{
  hash: string;
  previous: string | null;
  remember: (hash: string) => void;
} | null>(null);

export function useRememberPage(ready: boolean) {
  const history = useContext(DashboardHistory);
  useEffect(() => {
    if (!ready || !history) return;
    const hash = history.hash || "#/";
    if (hash !== history.previous) history.remember(hash);
  }, [ready, history]);
}

/** Detail pages are keyed by workspace and record, so a new target remounts them. */
export function useMissingPage(status: number | undefined): boolean {
  const [started] = useState(targetGeneration);
  return missingPage(status ?? 0, started, targetGeneration());
}

/** Project and tool detail loads also classify an invalid ID as a missing page. */
export function useMissingBuilderPage(error: unknown): boolean {
  return useMissingPage(loadFailureKind(error) === "notFound" ? 404 : undefined);
}
