import { describe, expect, test } from "vitest";

import { nextValue } from "./Segmented";

const options = [{ value: "all" }, { value: "enabled" }, { value: "approval" }] as const;

describe("nextValue", () => {
  test("ArrowRight moves to the next option", () => {
    expect(nextValue(options, "all", "ArrowRight")).toBe("enabled");
  });
  test("ArrowRight wraps from the last option to the first", () => {
    expect(nextValue(options, "approval", "ArrowRight")).toBe("all");
  });
  test("ArrowLeft wraps from the first option to the last", () => {
    expect(nextValue(options, "all", "ArrowLeft")).toBe("approval");
  });
  test("other keys keep the current value", () => {
    expect(nextValue(options, "enabled", "Enter")).toBe("enabled");
  });
});
