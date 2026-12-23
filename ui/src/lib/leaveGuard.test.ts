import { afterEach, describe, expect, it, vi } from "vitest";

import { holdMoves, moveHeld } from "./leaveGuard";

afterEach(() => vi.unstubAllGlobals());

describe("moveHeld", () => {
  it("puts the address back and asks, until released", () => {
    const pushed: string[] = [];
    const location = { hash: "#/branding" };
    vi.stubGlobal("window", { location, history: { pushState: (_: unknown, __: string, to: string) => pushed.push((location.hash = to)) } });
    const asked: string[] = [];
    expect(moveHeld()).toBe(false);
    const release = holdMoves((to) => asked.push(to));
    expect(moveHeld()).toBe(false);
    location.hash = "#/tenants";
    expect(moveHeld()).toBe(true);
    expect([location.hash, asked, pushed]).toEqual(["#/branding", ["#/tenants"], ["#/branding"]]);
    location.hash = "";
    expect(moveHeld()).toBe(true);
    expect(asked).toEqual(["#/tenants", "#/"]);
    release();
    location.hash = "#/tenants";
    expect(moveHeld()).toBe(false);
  });
});
