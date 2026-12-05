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
