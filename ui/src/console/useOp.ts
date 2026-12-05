import { useCallback, useEffect, useState } from "react";

import type { ConsoleClient } from "./client";

/** Loads `path` from the operator API; `reload` fetches it again. */
export function useOp<T>(client: ConsoleClient, path: string | null) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (!path) return;
    let live = true;
    client
      .get<T>(path)
      .then((d) => live && (setData(d), setError(null)))
      .catch((e: unknown) => live && setError(e instanceof Error ? e.message : String(e)));
    return () => {
      live = false;
    };
  }, [client, path, tick]);
  return { data, error, reload: useCallback(() => setTick((t) => t + 1), []) };
}

export function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
