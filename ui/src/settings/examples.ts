import type { Operation } from "./spec";

/** The tenant and project chosen at the top of Settings. */
export interface ApiContext {
  tenant?: string;
  project?: { id: string; slug: string };
}

export const LANGS = [
  { value: "curl", label: "curl" },
  { value: "js", label: "JavaScript" },
  { value: "python", label: "Python" },
] as const;
export type Lang = (typeof LANGS)[number]["value"];

function known(name: string, ctx: ApiContext): string | undefined {
  if (name === "tenant") return ctx.tenant;
  if (name === "project") return ctx.project?.slug;
  if (name === "project_id") return ctx.project?.id;
}

/** Puts the chosen tenant and project into an address; other placeholders stay. */
export function fillPath(path: string, ctx: ApiContext): string {
  return path.replace(/\{(\w+)\}/g, (whole, name: string) => {
    const v = known(name, ctx);
    return v === undefined ? whole : encodeURIComponent(v);
  });
}

/** The whole address, with the query parameters it can't do without. */
export function requestUrl(op: Operation, baseUrl: string, ctx: ApiContext, query: Record<string, string> = {}): string {
  const q: string[] = [];
  for (const p of op.params) {
    if (p.in !== "query") continue;
    const v = query[p.name] ?? (p.required ? known(p.name, ctx) : undefined);
    if (v !== undefined) q.push(`${p.name}=${encodeURIComponent(v)}`);
    else if (p.required) q.push(`${p.name}={${p.name}}`);
  }
  return baseUrl + fillPath(op.path, ctx) + (q.length ? `?${q.join("&")}` : "");
}

/** A request to copy. The token is always read from the environment. */
export function snippet(
  lang: Lang,
  op: Operation,
  baseUrl: string,
  ctx: ApiContext,
  use: { body?: unknown; query?: Record<string, string> } = {},
): string {
  const url = requestUrl(op, baseUrl, ctx, use.query);
  const file = op.requestType !== undefined && op.requestType !== "application/json";
  const body = file ? undefined : (use.body ?? op.request);
  return { curl, js, python }[lang]({ method: op.method, url, body, file: file ? op.requestType : undefined, json: answersJson(op) });
}

interface Request {
  method: string;
  url: string;
  body: unknown;
  /** Content type of a body sent as a file. */
  file?: string;
  json: boolean;
}

const answersJson = (op: Operation) => op.responses.some((r) => r.type?.includes("json"));

function shell(s: string): string {
  return `'${s.replace(/'/g, "'\\''")}'`;
}

function curl({ method, url, body, file }: Request): string {
  const lines = [`curl ${method === "GET" ? "" : `-X ${method} `}"${url}"`, `-H "Authorization: Bearer $MCP_FORGE_TOKEN"`];
  if (file) lines.push(`-H "Content-Type: ${file}"`, "--data-binary @logo.png");
  else if (body !== undefined) lines.push(`-H "Content-Type: application/json"`, `-d ${shell(JSON.stringify(body, null, 2))}`);
  return lines.join(" \\\n  ");
}

const indent = (s: string, by: string) => s.replace(/\n/g, `\n${by}`);

function js({ method, url, body, file, json }: Request): string {
  const headers = ["Authorization: `Bearer ${process.env.MCP_FORGE_TOKEN}`"];
  if (file) headers.push(`"Content-Type": "${file}"`);
  else if (body !== undefined) headers.push(`"Content-Type": "application/json"`);
  const lines = [
    ...(file ? [`import { readFile } from "node:fs/promises";`, ""] : []),
    `const res = await fetch(${JSON.stringify(url)}, {`,
    ...(method === "GET" ? [] : [`  method: "${method}",`]),
    "  headers: {",
    ...headers.map((h) => `    ${h},`),
    "  },",
    ...(file ? [`  body: await readFile("logo.png"),`] : []),
    ...(!file && body !== undefined ? [`  body: JSON.stringify(${indent(JSON.stringify(body, null, 2), "  ")}),`] : []),
    "});",
    "if (!res.ok) throw new Error(`${res.status} ${await res.text()}`);",
    ...(json ? ["console.log(await res.json());"] : ["console.log(res.status, await res.text());"]),
  ];
  return lines.join("\n");
}

function python({ method, url, body, file, json }: Request): string {
  const lines = [
    "import os",
    "import requests",
    "",
    `res = requests.${method.toLowerCase()}(`,
    `    ${JSON.stringify(url)},`,
    file
      ? `    headers={"Authorization": f"Bearer {os.environ['MCP_FORGE_TOKEN']}", "Content-Type": "${file}"},`
      : `    headers={"Authorization": f"Bearer {os.environ['MCP_FORGE_TOKEN']}"},`,
    ...(file ? [`    data=open("logo.png", "rb"),`] : []),
    ...(!file && body !== undefined ? [`    json=${indent(pyValue(body), "    ")},`] : []),
    ")",
    "res.raise_for_status()",
    json ? "print(res.json())" : "print(res.status_code, res.text)",
  ];
  return lines.join("\n");
}

function pyValue(v: unknown, pad = ""): string {
  if (v === null || v === undefined) return "None";
  if (typeof v === "boolean") return v ? "True" : "False";
  if (typeof v !== "object") return JSON.stringify(v);
  const inner = `${pad}    `;
  const [open, close, parts] = Array.isArray(v)
    ? ["[", "]", v.map((x) => pyValue(x, inner))]
    : ["{", "}", Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}: ${pyValue(x, inner)}`)];
  return parts.length ? `${open}\n${parts.map((p) => `${inner}${p},\n`).join("")}${pad}${close}` : open + close;
}
