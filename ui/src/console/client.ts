const KEY = "forge-operator-token";

/** A failed operator API call. */
export class ConsoleError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** A 422's per-field problems. */
    readonly fields: { field: string; message: string }[] = [],
  ) {
    super(message);
  }
}

type Storage = Pick<globalThis.Storage, "getItem" | "setItem" | "removeItem">;

/**
 * The operator API (`/operator/v1`) with a pasted operator token. The token
 * lives in sessionStorage (gone when the tab closes) and is dropped as soon
 * as the API refuses it.
 */
export function makeConsoleClient(opts: {
  fetch?: (url: string, init?: RequestInit) => Promise<Response>;
  storage?: Storage;
  onSignedOut: () => void;
}) {
  const doFetch = opts.fetch ?? ((u: string, i?: RequestInit) => fetch(u, i));
  const store = opts.storage ?? sessionStorage;

  async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
    const headers = new Headers({ accept: "application/json", authorization: `Bearer ${store.getItem(KEY) ?? ""}` });
    if (body !== undefined) headers.set("content-type", "application/json");
    const r = await doFetch(`/operator/v1${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "omit",
    });
    if (r.status === 204) return null as T;
    const data = await r.json().catch(() => null);
    if (!r.ok) {
      const err = (
        data as { error?: { code?: string; message?: string; fields?: { field: string; message: string }[] } } | null
      )?.error;
      if (r.status === 401) {
        store.removeItem(KEY);
        opts.onSignedOut();
      }
      throw new ConsoleError(r.status, err?.code ?? "error", err?.message ?? `Request failed (${r.status})`, err?.fields ?? []);
    }
    return data as T;
  }

  return {
    signedIn: () => !!store.getItem(KEY),
    signIn: (token: string) => store.setItem(KEY, token.trim()),
    signOut: () => store.removeItem(KEY),
    get: <T = unknown>(path: string) => call<T>("GET", path),
    send: <T = unknown>(method: "POST" | "PUT" | "PATCH" | "DELETE", path: string, body?: unknown) => call<T>(method, path, body),
  };
}

export type ConsoleClient = ReturnType<typeof makeConsoleClient>;
