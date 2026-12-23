import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";

/** Where "mcp-forge" may still stand, how often, and why. Anything new is
 * a name an operator's customers would see: use `brand().name`, or no name.
 * (`MCP_FORGE_…` settings are not looked for: programs read them.) */
const ALLOWED: { file: string; text: string; times?: number; why: string }[] = [
  { file: "index.html", text: "<title>mcp-forge</title>", why: "the title without a brand; the server replaces it" },
  { file: "src/lib/brand.ts", text: 'name: "mcp-forge",', why: "the name without a brand" },
  { file: "src/lib/target.ts", text: '"X-Mcp-Forge"', why: "a header software reads" },
  { file: "src/lib/theme.ts", text: '"mcp-forge.theme"', why: "a browser storage name" },
  { file: "src/lib/snippets.ts", text: 'info.exe ?? "mcp-forge"', why: "the program to start (self-hosted)" },
  { file: "src/lib/snippets.ts", text: "The client starts mcp-forge itself.", why: "the program to start (self-hosted)" },
  { file: "src/pages/ConnectTab.tsx", text: "the client start mcp-forge for you", why: "the program to start (self-hosted)" },
  { file: "src/pages/AuthTab.tsx", text: "(service <code>mcp-forge</code>,", why: "the keychain entry to look for (self-hosted)" },
  { file: "src/pages/Login.tsx", text: "mcp-forge user passwd", why: "a command" },
  { file: "src/pages/OperatorForgot.tsx", text: "mcp-forge operator passwd", why: "a command" },
  { file: "src/pages/Setup.tsx", text: "mcp-forge serve", times: 2, why: "a command" },
  { file: "src/branding/BrandingPage.tsx", text: "Add a product name to remove mcp-forge everywhere.", why: "says what goes away" },
  { file: "src/branding/BrandingPage.tsx", text: "Using the mcp-forge mark", times: 2, why: "says what goes away" },
  { file: "src/branding/BrandingPage.tsx", text: "Go back to mcp-forge's name and look?", why: "says what comes back" },
];

const ROOT = join(import.meta.dirname, "../..");

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return files(p);
    return /\.(tsx?|css|html)$/.test(e.name) && !/\.test\.tsx?$/.test(e.name) ? [p] : [];
  });
}

/** The file without comments. A `//` counts only where a line or a space
 * comes before it, so addresses stay. */
function code(path: string): string {
  const text = readFileSync(path, "utf8");
  return text.replace(/<!--[\s\S]*?-->/g, "").replace(/(^|\s)\/\*[\s\S]*?\*\//g, "$1").replace(/(^|\s)\/\/.*$/gm, "$1");
}

describe("the old name", () => {
  it("is nowhere people see it", () => {
    const left: string[] = [];
    const unused = new Set(ALLOWED);
    for (const path of [join(ROOT, "index.html"), join(ROOT, "portal.html"), ...files(join(ROOT, "src"))]) {
      const file = relative(ROOT, path).replaceAll("\\", "/");
      let text = code(path);
      for (const a of ALLOWED.filter((a) => a.file === file)) {
        if (text.split(a.text).length - 1 === (a.times ?? 1)) unused.delete(a);
        text = text.replaceAll(a.text, "");
      }
      for (const line of text.split("\n")) if (/mcp-forge/i.test(line)) left.push(`${file}: ${line.trim()}`);
    }
    expect(left).toEqual([]);
    expect([...unused].map((a) => `${a.file} no longer says: ${a.text}`)).toEqual([]);
  });
});
