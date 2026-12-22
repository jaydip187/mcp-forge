import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { UpgradeComplete } from "../pages/UpgradePage";
import { defaultForm, STEP_IDS, stepLabel, toRequest, upgradeFieldErrors, type UpgradeForm } from "./upgrade";
import { parseRoute } from "./router";

describe("upgrade completion", () => {
  const report = {
    console_url: "https://new.example.org/console",
    portal_url: "https://new.example.org/t/demo/",
    disabled_tools: [],
    reconnect_apps: [],
    replacement_keys: [["shop", "mcpf_replacement"]] as [string, string][],
    operator_token: "mcpop_legacy",
  };

  it("directs the administrator to the dashboard and keeps the portal and replacement MCP keys separate", () => {
    const html = renderToStaticMarkup(createElement(UpgradeComplete, { report, restarted: true }));
    expect(html).toContain(`href="${report.console_url}"`);
    expect(html).toContain(report.portal_url);
    expect(html).toContain("mcpf_replacement");
    expect(html).not.toContain("mcpop_legacy");
    expect(html).not.toMatch(/operator token/i);
  });

  it("shows local provisioning instructions for API upgrades", () => {
    const api = { ...report, replacement_keys: [], operator_setup: "Run mcp-forge operator add alice --admin" };
    const html = renderToStaticMarkup(createElement(UpgradeComplete, { report: api, restarted: true }));
    expect(html).toContain(api.operator_setup);
    expect(html).not.toMatch(/copy .*keys/i);
  });
});

const ok: UpgradeForm = {
  superuserUrl: "postgres://postgres:pw@127.0.0.1/postgres",
  database: "mcp_forge",
  publicScheme: "http",
  publicHost: "localhost",
  tenantSlug: "my-pc",
  tenantName: "My PC",
  roles: "create",
  appPassword: "",
  operatorPassword: "",
};

describe("upgrade form", () => {
  it("accepts_a_complete_form", () => {
    expect(upgradeFieldErrors(ok)).toEqual({});
  });

  it("refuses_ports_schemes_and_bad_slugs", () => {
    expect(upgradeFieldErrors({ ...ok, publicHost: "localhost:7410" }).publicHost).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, publicHost: "http://x" }).publicHost).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, tenantSlug: "Bad Slug" }).tenantSlug).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, database: "1db" }).database).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, superuserUrl: " " }).superuserUrl).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, tenantName: "" }).tenantName).toBeTruthy();
    expect(upgradeFieldErrors({ ...ok, roles: "use" }).appPassword).toBeTruthy();
  });

  it("defaults_come_from_the_page_and_machine", () => {
    const f = defaultForm(new URL("http://localhost:7410/"), "MY-PC");
    expect(f.publicHost).toBe("localhost");
    expect(f.publicScheme).toBe("http");
    expect(f.tenantSlug).toBe("my-pc");
    expect(f.database).toBe("mcp_forge");
    expect(defaultForm(new URL("https://mcp.example.com/"), "").tenantSlug).toBe("default");
    expect(defaultForm(new URL("https://mcp.example.com/"), "").publicScheme).toBe("https");
  });

  it("sends_the_server_shape", () => {
    expect(toRequest({ ...ok, roles: "use", appPassword: "a", operatorPassword: "o" })).toEqual({
      superuser_url: ok.superuserUrl,
      database: "mcp_forge",
      public_scheme: "http",
      public_host: "localhost",
      tenant_slug: "my-pc",
      tenant_name: "My PC",
      existing_roles: { mode: "use", app_password: "a", operator_password: "o" },
    });
    expect(toRequest(ok).existing_roles).toEqual({ mode: "create" });
  });

  it("labels_every_step", () => {
    for (const id of STEP_IDS) expect(stepLabel(id)).toBeTruthy();
    expect(stepLabel("roles")).toBe("Create roles");
  });

  it("has_a_route", () => {
    expect(parseRoute("#/upgrade")).toEqual({ name: "upgrade" });
  });
});
