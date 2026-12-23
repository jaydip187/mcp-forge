/** Reads the operator API's description (`/operator/v1/openapi.json`) for the Settings pages. */

/** `home`: My projects only. */
export type Level = "install" | "home" | "tenant" | "project";
export type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

export interface Param {
  name: string;
  in: "path" | "query" | "header";
  required: boolean;
  description: string;
  default?: string;
}

/** A top-level field of a JSON body. */
export interface Field {
  name: string;
  type: string;
  required: boolean;
  description: string;
}

export interface Operation {
  id: string;
  method: Method;
  path: string;
  name: string;
  description: string;
  category: string;
  level: Level;
  /** Every permission it needs; empty when any token will do. */
  scopes: string[];
  params: Param[];
  requestType?: string;
  request?: unknown;
  fields: Field[];
  responses: { status: string; description: string; type?: string; example?: unknown }[];
}

const METHODS = ["get", "post", "put", "patch", "delete"] as const;

const CATEGORIES = {
  "tenant-apis": [
    "Tenants",
    "Secrets",
    "Members and users",
    "Connected apps",
    "Domains",
    "Branding",
    "Install branding",
    "Usage and audit",
    "Webhooks",
    "Templates",
    "Signing keys",
    "API tokens",
  ],
  "project-apis": ["Projects", "Tools", "Auth", "Databases", "Context", "Specs and import", "Calls", "Access keys", "Publishing and updates"],
} as const;

export type ApiTab = keyof typeof CATEGORIES;

interface Schema {
  $ref?: string;
  type?: string | string[];
  description?: string;
  default?: unknown;
  enum?: unknown[];
  items?: Schema;
  required?: string[];
  properties?: Record<string, Schema>;
}
type Content = Record<string, { schema?: Schema; example?: unknown }>;
interface RawOperation {
  operationId: string;
  summary: string;
  description: string;
  tags: string[];
  "x-level": Level;
  "x-scope"?: string | string[];
  parameters?: { name: string; in: Param["in"]; required?: boolean; description?: string; schema?: Schema }[];
  requestBody?: { content: Content };
  responses: Record<string, { description?: string; content?: Content }>;
}
interface RawSpec {
  servers?: { url: string }[];
  paths: Record<string, Partial<Record<(typeof METHODS)[number], RawOperation>>>;
  components?: { schemas?: Record<string, Schema> };
}

export function parseSpec(doc: unknown): { baseUrl: string; operations: Operation[] } {
  const spec = doc as RawSpec | null;
  if (!spec || typeof spec.paths !== "object") throw new Error("The server's API description couldn't be read.");
  const named = (s?: Schema) => (s?.$ref ? spec.components?.schemas?.[s.$ref.split("/").pop()!] : s);
  const operations: Operation[] = [];
  for (const [path, item] of Object.entries(spec.paths)) {
    for (const m of METHODS) {
      const o = item[m];
      if (!o) continue;
      const [requestType, body] = Object.entries(o.requestBody?.content ?? {})[0] ?? [];
      const schema = named(body?.schema);
      operations.push({
        id: o.operationId,
        method: m.toUpperCase() as Method,
        path,
        name: o.summary,
        description: o.description,
        category: o.tags[0] ?? "",
        level: o["x-level"],
        scopes: [o["x-scope"] ?? []].flat(),
        params: (o.parameters ?? []).map((p) => ({
          name: p.name,
          in: p.in,
          required: p.required ?? false,
          description: p.description ?? "",
          default: p.schema?.default === undefined ? undefined : String(p.schema.default),
        })),
        requestType,
        request: body?.example,
        fields: Object.entries(schema?.properties ?? {}).map(([name, s]) => ({
          name,
          type: typeName(s),
          required: schema?.required?.includes(name) ?? false,
          description: describe(s),
        })),
        responses: Object.entries(o.responses)
          .filter(([status]) => status.startsWith("2"))
          .map(([status, r]) => {
            const [type, c] = Object.entries(r.content ?? {})[0] ?? [];
            return { status, description: r.description ?? "", type, example: c?.example };
          }),
      });
    }
  }
  return { baseUrl: spec.servers?.[0]?.url ?? "", operations };
}

function typeName(s: Schema): string {
  const t = [s.type ?? "object"].flat().filter((x) => x !== "null");
  return t[0] === "array" ? `${s.items?.type ? [s.items.type].flat()[0] : "object"} list` : t.join(" or ");
}

function describe(s: Schema): string {
  const choices = s.enum ?? s.items?.enum;
  return [
    s.description,
    choices && `One of ${choices.map((c) => `\`${String(c)}\``).join(", ")}`,
    s.default !== undefined && `Default ${JSON.stringify(s.default)}`,
  ]
    .filter(Boolean)
    .join(". ");
}

/** A tab's endpoints by category, in reading order. An unknown category goes last rather than missing. */
export function forTab(ops: Operation[], tab: ApiTab): { category: string; operations: Operation[] }[] {
  const mine = ops.filter((o) => tabOf(o) === tab);
  const order = [...new Set<string>([...CATEGORIES[tab], ...mine.map((o) => o.category)])];
  return order.map((category) => ({ category, operations: mine.filter((o) => o.category === category) })).filter((g) => g.operations.length > 0);
}

export function tabOf(o: Operation): ApiTab {
  return o.level === "project" || o.level === "home" ? "project-apis" : "tenant-apis";
}

/** Endpoints whose name, address or description has every word of `query`. */
export function search(ops: Operation[], query: string): Operation[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return ops.filter((o) => {
    const text = `${o.name} ${o.method} ${o.path} ${o.description}`.toLowerCase();
    return words.every((w) => text.includes(w));
  });
}
