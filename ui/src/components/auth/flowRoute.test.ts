import { describe, expect, test } from "vitest";

import { routeFor } from "./flowRoute";

describe("routeFor", () => {
  test("cycles through agents and sources so each call looks different", () => {
    expect(routeFor(0)).toEqual({ agent: 0, source: 1 });
    expect(routeFor(1)).toEqual({ agent: 1, source: 0 });
    expect(routeFor(2)).toEqual({ agent: 2, source: 3 });
    expect(routeFor(3)).toEqual({ agent: 0, source: 2 });
  });
});
