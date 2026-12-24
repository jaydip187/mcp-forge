import { authHeaders, NOT_JSON_MESSAGE, targetGeneration } from "@/lib/target";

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

/** Management requests use the same dashboard session as tenant requests. */
export function makeConsoleClient(opts: {
  fetch?: (url: string, init?: RequestInit) => Promise<Response>;
  onSignedOut: () => void;
}) {
  const doFetch = opts.fetch ?? ((u: string, i?: RequestInit) => fetch(u, i));

  async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
    const gen = targetGeneration();
    const auth = authHeaders("operator");
    const headers = new Headers({ ...auth.headers, accept: "application/json" });
    if (body !== undefined) headers.set("content-type", "application/json");
    const r = await doFetch(`/operator/v1${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: auth.credentials,
    });
    const text = await r.text().catch(() => "");
    let data: unknown = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {
      if (r.ok) throw new ConsoleError(r.status, "not_json", NOT_JSON_MESSAGE);
    }
    if (gen !== targetGeneration()) {
      throw new ConsoleError(0, "target_changed", "The dashboard context changed before this finished.");
    }
    if (!r.ok) {
      const err = (
        data as { error?: { code?: string; message?: string; fields?: { field: string; message: string }[] } } | null
      )?.error;
      if (r.status === 401) opts.onSignedOut();
      throw new ConsoleError(r.status, err?.code ?? "error", err?.message ?? `Request failed (${r.status})`, err?.fields ?? []);
    }
    return data as T;
  }

  return {
    get: <T = unknown>(path: string) => call<T>("GET", path),
    send: <T = unknown>(method: "POST" | "PUT" | "PATCH" | "DELETE", path: string, body?: unknown) => call<T>(method, path, body),
  };
}

export type ConsoleClient = ReturnType<typeof makeConsoleClient>;
