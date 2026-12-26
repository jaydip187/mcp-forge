/**
 * What the server is told about a page that crashed. Never the message,
 * an id from the address or anything typed: those can hold a customer's data.
 */
export interface CrashReport {
  /** The page's route with every value replaced, such as `/p/:id/tools`. */
  route: string;
  version: string;
  error_type: string;
  /** Places in our own files, such as `main-Ab12.js:12:345`. */
  positions: string[];
}

const MAX_POSITIONS = 10;

/** Every fixed word of the two apps' routes. Anything else is a value. */
const ROUTE_WORDS = new Set(
  (
    "t p tools specs reimport import auth databases context quality calls audit connect settings " +
    "new new-sql new-graphql new-nosql new-chain approvals users upgrade oauth consent " +
    "tenants templates branding tokens tenant-apis project-apis mcp-servers servers server overview connections secrets members keys my-keys " +
    "apps domains access verify"
  ).split(" "),
);

export function routePattern(hash: string): string {
  const path = hash.replace(/^#\/?/, "").split("?")[0] ?? "";
  const parts = path.split("/").filter(Boolean);
  return `/${parts.map((p) => (ROUTE_WORDS.has(p) ? p : ":id")).join("/")}`;
}

export function crashReport(error: unknown, hash: string, version: string): CrashReport {
  const e = error instanceof Error ? error : null;
  // The stack starts with the message, which may look like a position.
  const stack = (e?.stack ?? "").replace(e?.message ?? "", "");
  const positions = stack
    .split("\n")
    .map((line) => /\/assets\/([\w.-]+\.js:\d+:\d+)\)?$/.exec(line.trim())?.[1])
    .filter((p) => p !== undefined)
    .slice(0, MAX_POSITIONS);
  return {
    route: routePattern(hash),
    version,
    error_type: e && /^[A-Za-z]{1,40}$/.test(e.name) ? e.name : "unknown",
    positions,
  };
}

/** Sends a report; the reference to quote, or `null` if it didn't arrive. */
export async function sendCrash(send: (report: CrashReport) => Promise<unknown>, report: CrashReport): Promise<string | null> {
  try {
    const reference = ((await send(report)) as { reference?: unknown } | null)?.reference;
    return typeof reference === "string" ? reference : null;
  } catch {
    return null;
  }
}
