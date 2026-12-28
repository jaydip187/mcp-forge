import { describe, expect, test } from "vitest";

import { ApiError } from "@/api";
import { errorDetails, errorKind, loadFailureKind } from "./errors";

describe("errorKind", () => {
  test("maps statuses to the full-page state they need", () => {
    expect(errorKind(new ApiError(404, "not_found", ""))).toBe("notFound");
    expect(errorKind(new ApiError(403, "forbidden", ""))).toBe("forbidden");
    expect(errorKind(new ApiError(500, "boom", ""))).toBe("server");
    expect(errorKind(new ApiError(503, "unavailable", ""))).toBe("server");
    expect(errorKind(new ApiError(0, "network", ""))).toBe("offline");
    expect(errorKind(new ApiError(401, "unauthorized", ""))).toBe("unauthorized");
  });

  test("errors a form can show inline get no page", () => {
    expect(errorKind(new ApiError(422, "invalid", ""))).toBeNull();
    expect(errorKind(new Error("x"))).toBeNull();
    expect(errorKind("nope")).toBeNull();
  });
});

describe("errorDetails", () => {
  test("is one copyable line: request, status, code and time", () => {
    expect(errorDetails(new ApiError(500, "boom", "Broke"), "GET", "/api/projects/x")).toMatch(
      /^GET \/api\/projects\/x · 500 boom · \d{4}-\d\d-\d\dT/,
    );
  });

  test("names the reference to look for in the server's log", () => {
    const e = new ApiError(500, "internal", "Broke", [], null, "A7F3K2QX");
    expect(errorDetails(e)).toMatch(/^500 internal · Reference A7F3K2QX · \d{4}-/);
  });

  test("leaves out the request when it isn't known", () => {
    expect(errorDetails(new Error("plain"))).toMatch(/^plain · \d{4}-/);
  });
});

describe("loadFailureKind", () => {
  test("a 400 on a page's main load means a bad id in the link: not found", () => {
    expect(loadFailureKind(new ApiError(400, "bad_request", "Invalid URL"))).toBe("notFound");
  });
  test("statuses with their own state keep it", () => {
    expect(loadFailureKind(new ApiError(403, "forbidden", ""))).toBe("forbidden");
    expect(loadFailureKind(new ApiError(0, "network", ""))).toBe("offline");
  });
  test("anything else is a server failure", () => {
    expect(loadFailureKind(new ApiError(422, "invalid", ""))).toBe("server");
    expect(loadFailureKind(new Error("x"))).toBe("server");
  });
});
