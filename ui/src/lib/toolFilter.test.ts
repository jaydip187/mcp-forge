import { describe, expect, test } from "vitest";

import type { ProjectSettings, Tool } from "@/types";
import { filterTools, toolCounts } from "./toolFilter";

const settings = { read_only: true, include_tags: [], exclude_tags: [], include_paths: [], exclude_paths: [] } as unknown as ProjectSettings;
const http = (name: string, method: string, extra: Partial<Tool> = {}) =>
  ({ id: name, name, description: `${name} does things`, enabled: true, tags: [], require_approval: false, kind: { type: "http", method, path_template: `/${name}` }, ...extra }) as unknown as Tool;

const tools = [
  http("listPets", "GET"),
  http("addPet", "POST"), // hidden: the project is read-only
  http("getOrder", "GET", { enabled: false }),
  http("refund", "GET", { require_approval: true, description: "Give money back" }),
];

describe("filterTools", () => {
  test("all keeps every tool", () => {
    expect(filterTools(tools, settings, "all", "").map((t) => t.name)).toEqual(["listPets", "addPet", "getOrder", "refund"]);
  });
  test("visible keeps the tools agents can see", () => {
    expect(filterTools(tools, settings, "visible", "").map((t) => t.name)).toEqual(["listPets", "refund"]);
  });
  test("hidden keeps tools turned off or hidden by a project setting", () => {
    expect(filterTools(tools, settings, "hidden", "").map((t) => t.name)).toEqual(["addPet", "getOrder"]);
  });
  test("approval keeps tools that wait for a person", () => {
    expect(filterTools(tools, settings, "approval", "").map((t) => t.name)).toEqual(["refund"]);
  });
  test("the search matches name, description and path, ignoring case", () => {
    expect(filterTools(tools, settings, "all", "MONEY").map((t) => t.name)).toEqual(["refund"]);
    expect(filterTools(tools, settings, "all", "/addpet").map((t) => t.name)).toEqual(["addPet"]);
  });
});

describe("toolCounts", () => {
  test("counts each filter", () => {
    expect(toolCounts(tools, settings)).toEqual({ all: 4, visible: 2, hidden: 2, approval: 1 });
  });
});
