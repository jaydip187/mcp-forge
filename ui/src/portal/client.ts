/** A failed portal API call, with the API's error code and message. */
export class PortalError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

export interface Client {
  setCsrf(token: string): void;
  get<T = unknown>(path: string): Promise<T>;
  send<T = unknown>(method: "POST" | "PUT" | "PATCH" | "DELETE", path: string, body?: unknown): Promise<T>;
}

/**
 * The portal API on this site (`{base}/portal/api`). The session is an
 * HttpOnly cookie; writes carry the session's CSRF token. A signed-out
 * answer hands the login URL to `onSignedOut`.
 */
export function makeClient(opts: {
  base: string;
  fetch?: (url: string, init?: RequestInit) => Promise<Response>;
  onSignedOut: (login: string) => void;
}): Client {
  const doFetch = opts.fetch ?? ((u: string, i?: RequestInit) => fetch(u, i));
  let csrf = "";

  async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
    const headers = new Headers({ accept: "application/json" });
    if (method !== "GET") headers.set("x-csrf-token", csrf);
    // A Blob (an uploaded file) goes as raw bytes with its own type.
    const raw = body instanceof Blob;
    if (raw) headers.set("content-type", body.type || "application/octet-stream");
    else if (body !== undefined) headers.set("content-type", "application/json");
    const r = await doFetch(`${opts.base}/portal/api${path}`, {
      method,
      headers,
      body: raw ? body : body === undefined ? undefined : JSON.stringify(body),
      credentials: "same-origin",
    });
    if (r.status === 204) return null as T;
    const data = await r.json().catch(() => null);
    if (!r.ok) {
      const err = (data as { error?: { code?: string; message?: string; login?: string } } | null)?.error;
      if (r.status === 401 && err?.code === "signed_out" && err.login) opts.onSignedOut(err.login);
      throw new PortalError(r.status, err?.code ?? "error", err?.message ?? `Request failed (${r.status})`);
    }
    return data as T;
  }

  return {
    setCsrf: (t) => {
      csrf = t;
    },
    get: (path) => call("GET", path),
    send: (method, path, body) => call(method, path, body),
  };
}

/** The site's path prefix (`""` or `/t/{slug}`), which the server writes into the page. */
export function siteBase(doc: Document = document): string {
  return doc.querySelector<HTMLMetaElement>('meta[name="forge-base"]')?.content ?? "";
}
