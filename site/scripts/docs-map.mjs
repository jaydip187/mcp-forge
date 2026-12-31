// The docs' page map: every page, its sidebar group, and which of the old
// single-page guide's section ids it holds. split-docs.mjs, the search index
// and docs/redirect.js are all generated from this.

const RAW = [
  ["Getting started", [
    ["Platform overview", []],
    ["Installation", ["first-run"]],
    ["Working in the web UI", ["ui"]],
    ["Project settings", []],
    ["Connect clients", ["connect"]],
    ["Troubleshooting", ["troubleshooting"]],
  ], "introduction"],
  ["Tutorials", [
    ["Build a library server", []],
    ["Chain two lookups", []],
    ["Publish documentation", []],
    ["Connect a Node app", []],
    ["Start a hosted workspace", []],
    ["Postman to MCP", []],
    ["PostgreSQL with Claude", []],
    ["Example library", []],
  ]],
  ["MCP clients", [
    ["Cursor", []],
    ["Codex", []],
    ["VS Code", []],
  ], "clients"],
  ["Authentication", [
    ["How authentication works", []],
    ["Client ID documents", []],
    ["Auth and secrets", ["secrets"], "sources"],
  ]],
  ["Sources", [
    ["OpenAPI and imports", ["openapi"]],
    ["Example: GitHub tool", ["http-tool"]],
    ["GraphQL", ["graphql"]],
    ["SQL", ["sql"]],
    ["Let agents explore a database", ["agent-sql"]],
    ["Allowing writes", ["writes"]],
    ["NoSQL", ["nosql"]],
  ]],
  ["Building tools", [
    ["Tool editor and testing", []],
    ["Resources and prompts", ["context"]],
    ["Chained tools", ["chains"]],
    ["Description quality", ["quality"]],
    ["Curating large APIs", ["large-apis"]],
    ["Share tools as YAML", ["yaml"]],
  ]],
  ["Operating", [
    ["CLI reference", ["cli"], "introduction"],
    ["Self-hosted REST API", []],
    ["Approvals", ["approvals"]],
    ["Call log and audit", ["calls"]],
    ["Logging", []],
    ["Errors, logs and restarts", []],
    ["Run it for a team", ["team"]],
  ]],
  ["Hosted", [
    ["Overview", ["hosted"]],
    ["Tenants", ["hosted-tenants"]],
    ["Admins, users and keys", ["hosted-people"]],
    ["My projects", ["hosted-my-projects"]],
    ["User check", []],
    ["Templates", ["hosted-templates"]],
    ["Sign-in", ["hosted-signin"]],
    ["Passing the person upstream", ["hosted-upstream"]],
    ["Portal", ["hosted-portal"]],
    ["Your own brand", []],
    ["Domains and branding", ["hosted-whitelabel"]],
    ["Running hosted mode", ["hosted-ops"]],
    ["API access", []],
    ["Operator endpoints", []],
  ]],
];

/** "Example: GitHub tool" → "example-github-tool". */
export const kebab = (s) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");

// Keep existing URLs stable when moving a page to a different sidebar group.
export const DOCS = RAW.map(([group, pages, folder = kebab(group)]) => ({
  group,
  pages: pages.map(([title, ids, directory = folder]) => {
    const slug = kebab(title);
    return { slug, title, ids, path: `${directory}/${slug}.html` };
  }),
}));

/** Pages in reading order, for Previous and Next. */
export const ORDER = DOCS.flatMap((g) => g.pages.map((p) => ({ ...p, group: g.group })));

const BY_ID = new Map(ORDER.flatMap((p) => p.ids.map((id) => [id, p.path])));

/** The page an old `docs/#id` link now lives on, relative to `docs/`; null if none. */
export function redirectFor(hash) {
  const id = (hash || "").replace(/^#/, "");
  return BY_ID.get(id) ?? null;
}

/** id → path, for the generated browser redirect. */
export const ID_TO_PATH = Object.fromEntries(BY_ID);
