import { useCallback, useEffect, useState } from "react";

import { ConsoleError, type ConsoleClient } from "./client";

/** Loads `path` from the operator API; `reload` fetches it again. */
export function useOp<T>(client: ConsoleClient, path: string | null) {
  const [data, setData] = useState<T | null>(null);
  const [failure, setFailure] = useState<{ message: string; status?: number } | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (!path) return;
    let live = true;
    client
      .get<T>(path)
      .then((d) => live && (setData(d), setFailure(null)))
      .catch((e: unknown) => live && setFailure({ message: errText(e), status: e instanceof ConsoleError ? e.status : undefined }));
    return () => {
      live = false;
    };
  }, [client, path, tick]);
  // For a change that answers with the new state.
  const put = useCallback((d: T) => (setData(() => d), setFailure(null)), []);
  return { data, error: failure?.message ?? null, status: failure?.status, put, reload: useCallback(() => setTick((t) => t + 1), []) };
}

export function errText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
