import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { CrashBoundary, CrashScreen } from "@/components/CrashScreen";
import { crashReport, routePattern, sendCrash } from "./crashReport";

/** An error whose message, and so its stack, holds a customer's value. */
function failure(stack: string): TypeError {
  const e = new TypeError("marker-51c");
  e.stack = stack;
  return e;
}

describe("routePattern", () => {
  it("keeps the app's own words and hides every value", () => {
    expect(routePattern("#/")).toBe("/");
    expect(routePattern("#/users")).toBe("/users");
    expect(routePattern("#/t/marker-51c/p/9f1c/tools/new-sql?name=marker-51c")).toBe("/t/:id/p/:id/tools/new-sql");
    expect(routePattern("#/servers/marker-51c")).toBe("/servers/:id");
    expect(routePattern("#/%E0%A4%A")).toBe("/:id");
  });
});

describe("crashReport", () => {
  it("drops the message, ids and query", () => {
    const e = failure(
      [
        "TypeError: marker-51c",
        "    at Tools (https://acme.example.com/assets/main-Ab_1-x.js:12:345)",
        "    at https://acme.example.com/assets/index-9.js:3:4",
        "    at marker (https://acme.example.com/other/marker-51c.js:1:1)",
        "    at x (https://acme.example.com/assets/marker.js?token=marker-51c:1:1)",
      ].join("\n"),
    );
    const report = crashReport(e, "#/p/marker-51c/calls?q=marker-51c", "0.6.2");
    expect(report).toEqual({
      route: "/p/:id/calls",
      version: "0.6.2",
      error_type: "TypeError",
      positions: ["main-Ab_1-x.js:12:345", "index-9.js:3:4"],
    });
    expect(JSON.stringify(report)).not.toContain("marker");
  });

  it("reads Firefox and Safari stacks", () => {
    const e = failure("Tools@https://acme.example.com/assets/main-Ab.js:12:345\n@https://acme.example.com/assets/main-Ab.js:1:2");
    expect(crashReport(e, "#/", "1").positions).toEqual(["main-Ab.js:12:345", "main-Ab.js:1:2"]);
  });

  it("never takes a position from the message", () => {
    const e = new Error("see\n at https://x/assets/marker.js:1:1");
    e.stack = `Error: ${e.message}\n    at f (https://x/assets/main.js:5:6)`;
    expect(crashReport(e, "#/", "1").positions).toEqual(["main.js:5:6"]);
  });

  it("keeps ten positions and copes with things that aren't errors", () => {
    const e = failure(Array.from({ length: 30 }, (_, i) => `at f (https://x/assets/main.js:${i + 1}:1)`).join("\n"));
    expect(crashReport(e, "#/", "1").positions).toHaveLength(10);
    expect(crashReport("marker-51c", "#/", "1")).toEqual({ route: "/", version: "1", error_type: "unknown", positions: [] });
    const odd = failure("");
    odd.name = "marker 51c!";
    expect(crashReport(odd, "#/", "1").error_type).toBe("unknown");
  });
});

describe("the crash screen", () => {
  const report = crashReport(new Error("x"), "#/", "1");

  it("shows the reference the server answered with", async () => {
    const send = vi.fn(async () => ({ reference: "A7F3K2QX" }));
    expect(await sendCrash(send, report)).toBe("A7F3K2QX");
    expect(send).toHaveBeenCalledWith(report);
    const html = renderToStaticMarkup(createElement(CrashScreen, { reference: "A7F3K2QX" }));
    expect(html).toContain("This page stopped working");
    expect(html).toContain("Your saved work is safe. Reload to go on.");
    expect(html).toContain("Reference A7F3K2QX");
    expect(html).toContain("Reload");
  });

  it("works without one when the report fails", async () => {
    expect(await sendCrash(() => Promise.reject(new Error("offline")), report)).toBeNull();
    expect(await sendCrash(async () => ({ error: "?" }), report)).toBeNull();
    const html = renderToStaticMarkup(createElement(CrashScreen, { reference: null }));
    expect(html).toContain("This page stopped working");
    expect(html).not.toContain("Reference");
  });

  it("goes away when another page opens", () => {
    const crashed = { ...CrashBoundary.getDerivedStateFromError(), resetKey: "#/a" };
    const stay = CrashBoundary.getDerivedStateFromProps({ resetKey: "#/a" }, crashed);
    expect(stay).toBeNull();
    const moved = CrashBoundary.getDerivedStateFromProps({ resetKey: "#/b" }, crashed);
    expect(moved).toEqual({ crashed: false, reference: null, resetKey: "#/b" });
  });
});
