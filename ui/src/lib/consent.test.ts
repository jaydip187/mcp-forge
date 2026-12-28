import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AppFacts } from "@/components/AppFacts";

const info = {
  client_name: "Claude Code",
  redirect_host: "localhost",
  app_site: "claude.ai" as string | null,
  local: true,
  project: { id: "1", name: "Demo", slug: "demo" },
};
const html = (over: Partial<typeof info>) => renderToStaticMarkup(createElement(AppFacts, { info: { ...info, ...over } }));

describe("what the Allow page says about an app", () => {
  it("names the app's site and warns about a local app", () => {
    const h = html({});
    expect(h).toContain("App&#x27;s site");
    expect(h).toContain("claude.ai");
    expect(h).toContain("This sends you back to an app on this computer. Allow it only if you just started connecting it.");
  });
  it("says neither for a registered app elsewhere", () => {
    const h = html({ app_site: null, local: false, redirect_host: "claude.ai" });
    expect(h).not.toContain("site</dt>");
    expect(h).not.toContain("this computer");
    expect(h).toContain("Sends you back to");
  });
});
