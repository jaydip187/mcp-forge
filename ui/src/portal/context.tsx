import { createContext, useCallback, useContext, useEffect, useState } from "react";

import { makeClient, PortalError, siteBase, type Client } from "./client";
import type { CrashReport } from "@/lib/crashReport";
import type { Session } from "./types";

export const client: Client = makeClient({
  base: siteBase(),
  onSignedOut: (login) => window.location.assign(login),
});

/** Reports a page that crashed. */
export const reportCrash = (report: CrashReport) => client.send("POST", "/client-errors", report);

const SessionContext = createContext<Session | null>(null);
export const SessionProvider = SessionContext.Provider;

export function useSession(): Session {
  const s = useContext(SessionContext);
  if (!s) throw new Error("useSession outside the portal");
  return s;
}

/** Loads `path` from the portal API; `reload` fetches it again. */
export function useLoad<T>(path: string | null) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (!path) return;
    let live = true;
    client
      .get<T>(path)
      .then((d) => live && (setData(d), setError(null)))
      .catch((e) => live && setError(e instanceof PortalError ? e.message : String(e)));
    return () => {
      live = false;
    };
  }, [path, tick]);
  const reload = useCallback(() => setTick((t) => t + 1), []);
  return { data, error, reload };
}

/** What to show under an Email field: the server refused the address, or a product didn't say whether they exist. */
export function emailProblem(e: unknown): string | undefined {
  if (!(e instanceof PortalError)) return undefined;
  if (e.code === "user_check_failed") return e.message;
  return e.code === "validation" && e.message.startsWith("email: ") ? e.message.slice(7) : undefined;
}

export function message(e: unknown): string {
  return e instanceof PortalError ? e.message : String(e);
}
