export interface Snippet {
  id: string;
  title: string;
  hint: string;
  code: string;
}

/**
 * How to add one MCP server to common clients. Clients sign in with OAuth
 * when they first connect, so no snippet carries a key or token.
 */
export function connectSnippets(slug: string, url: string): Snippet[] {
  const quoted = /^[A-Za-z0-9_./:@=-]+$/.test(slug) ? slug : `'${slug.replace(/'/g, "'\''")}'`;
  return [
    {
      id: "claude",
      title: "Claude",
      hint: "Settings → Connectors → Add custom connector, then paste this URL. Claude asks you to sign in.",
      code: url,
    },
    {
      id: "claude-code",
      title: "Claude Code",
      hint: "Run in your terminal, then /mcp to sign in.",
      code: `claude mcp add --transport http ${quoted} ${url}`,
    },
    {
      id: "vscode",
      title: "VS Code",
      hint: "In .vscode/mcp.json.",
      code: JSON.stringify({ servers: { [slug]: { type: "http", url } } }, null, 2),
    },
    {
      id: "json",
      title: "Other clients",
      hint: "For clients that read an mcpServers file, such as Cursor's mcp.json.",
      code: JSON.stringify({ mcpServers: { [slug]: { type: "http", url } } }, null, 2),
    },
  ];
}

/** Stands in for an access key; the real one is shown only when it is created. */
export const KEY_PLACEHOLDER = "mcpf_YOUR_KEY";

export type ConnectKind = "curl" | "claude-desktop" | "generic-json";

/** The MCP revision whose requests stand alone (no initialize round trip). */
const STATELESS = "2026-07-28";

/** A short server name for client configs: the endpoint's last path segment. */
function serverName(url: string): string {
  try {
    const last = new URL(url).pathname.split("/").filter(Boolean).pop();
    if (last && /^[A-Za-z0-9_-]+$/.test(last)) return last;
  } catch {
    // Not a full URL; fall through.
  }
  return "mcp-forge";
}

/**
 * How a program that holds an access key reaches one MCP endpoint. Without
 * `key` the snippet carries `mcpf_YOUR_KEY`, never a made-up secret.
 */
export function connectSnippet(kind: ConnectKind, url: string, key?: string): string {
  const k = key ?? KEY_PLACEHOLDER;
  const name = serverName(url);
  switch (kind) {
    case "curl": {
      const body = JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "tools/list",
        params: {
          _meta: {
            "io.modelcontextprotocol/protocolVersion": STATELESS,
            "io.modelcontextprotocol/clientCapabilities": {},
          },
        },
      });
      return [
        `curl -sS ${url} \\`,
        `  -H "Authorization: Bearer ${k}" \\`,
        `  -H "Content-Type: application/json" \\`,
        `  -H "Accept: application/json, text/event-stream" \\`,
        `  -H "MCP-Protocol-Version: ${STATELESS}" \\`,
        `  -H "Mcp-Method: tools/list" \\`,
        `  -d '${body}'`,
      ].join("\n");
    }
    case "claude-desktop":
      // Claude Desktop runs local servers; mcp-remote bridges to the HTTP endpoint with the key.
      return JSON.stringify(
        {
          mcpServers: {
            [name]: {
              command: "npx",
              args: ["-y", "mcp-remote", url, "--header", "Authorization:${AUTH_HEADER}"],
              env: { AUTH_HEADER: `Bearer ${k}` },
            },
          },
        },
        null,
        2,
      );
    case "generic-json":
      return JSON.stringify(
        { mcpServers: { [name]: { type: "http", url, headers: { Authorization: `Bearer ${k}` } } } },
        null,
        2,
      );
  }
}

export { verifySnippet, VERIFY_LANGS, type VerifyInfo, type VerifyLang } from "@/lib/verify";
