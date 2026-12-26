// The docs' page map: every page, its sidebar group, and which of the old
// single-page guide's section ids it holds. split-docs.mjs, the search index
// and docs/redirect.js are all generated from this.

const RAW = [
  ["Introduction", [
    ["Installation", ["first-run"]],
    ["Working in the web UI", ["ui"]],
    ["Connect clients", ["connect"]],
    ["CLI reference", ["cli"]],
    ["Troubleshooting", ["troubleshooting"]],
  ]],
  ["Sources", [
    ["OpenAPI and imports", ["openapi"]],
    ["Example: GitHub tool", ["http-tool"]],
    ["Auth and secrets", ["secrets"]],
    ["GraphQL", ["graphql"]],
    ["SQL", ["sql"]],
    ["Let agents explore a database", ["agent-sql"]],
    ["Allowing writes", ["writes"]],
    ["NoSQL", ["nosql"]],
  ]],
  ["Building tools", [
    ["Resources and prompts", ["context"]],
    ["Chained tools", ["chains"]],
    ["Description quality", ["quality"]],
    ["Curating large APIs", ["large-apis"]],
    ["Share tools as YAML", ["yaml"]],
  ]],
  ["Operating", [
    ["Approvals", ["approvals"]],
    ["Call log and audit", ["calls"]],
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
  ]],
];

/** "Example: GitHub tool" → "example-github-tool". */
export const kebab = (s) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");

export const DOCS = RAW.map(([group, pages]) => ({
  group,
  pages: pages.map(([title, ids]) => {
    const slug = kebab(title);
    return { slug, title, ids, path: `${kebab(group)}/${slug}.html` };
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
