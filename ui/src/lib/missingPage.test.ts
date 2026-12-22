import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { ApiError } from "@/api";
import { NotFoundPage } from "@/components/NotFoundPage";
import { DashboardHistory, missingPage, recoveryHref, useMissingBuilderPage } from "./missingPage";

describe("missing dashboard record", () => {
  it("requires a current 404", () => {
    expect(missingPage(404, 1, 1)).toBe(true);
    for (const code of [0, 401, 403, 500]) expect(missingPage(code, 1, 1)).toBe(false);
    expect(missingPage(404, 1, 2)).toBe(false);
  });

  it("retains the builder's missing-page classification for malformed record IDs", () => {
    function Detail({ status }: { status: number }) {
      return useMissingBuilderPage(new ApiError(status, "error", "")) ? "missing" : "other";
    }
    for (const status of [400, 404]) expect(renderToStaticMarkup(createElement(Detail, { status }))).toBe("missing");
    for (const status of [0, 401, 403, 500]) expect(renderToStaticMarkup(createElement(Detail, { status }))).toBe("other");
  });

  it("recovers locally even on a direct entry", () => {
    for (const href of [null, "", "https://outside.example/", "//outside.example", "#/p/%", "#/bad", "#/p/id/no-such-tab"]) {
      expect(recoveryHref(href)).toBe("/");
    }
    expect(recoveryHref("#/tenants")).toBe("#/tenants");
    expect(recoveryHref("#/t/acme/p/one/auth")).toBe("#/t/acme/p/one/auth");
  });

  it("shows both local recovery links on the themed page", () => {
    const page = createElement(NotFoundPage);
    const direct = renderToStaticMarkup(page);
    for (const label of ["404", "Page not found", "Go back", "Back to dashboard"]) expect(direct).toContain(label);
    expect(direct.match(/href="\/"/g)).toHaveLength(2);
    const value = { hash: "#/bad", previous: "#/tenants", remember: () => {} };
    const local = renderToStaticMarkup(createElement(DashboardHistory.Provider, { value }, page));
    expect(local).toContain('href="#/tenants"');
    expect(local).toContain('href="/"');
  });
});
