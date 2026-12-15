import { describe, expect, test } from "vitest";

import { filterProjects } from "./SidebarSearch";

const list = [{ name: "Stripe billing" }, { name: "GitHub" }];

describe("filterProjects", () => {
  test("matches part of a name, ignoring case", () => {
    expect(filterProjects(list, "strip")).toEqual([{ name: "Stripe billing" }]);
  });
  test("an empty query keeps every project", () => {
    expect(filterProjects(list, "")).toBe(list);
  });
  test("surrounding spaces and capitals don't matter", () => {
    expect(filterProjects(list, "  GIT ")).toEqual([{ name: "GitHub" }]);
  });
});
