import { describe, expect, it } from "vitest";

import { answerError, countdown, newCalls, secondsLeft } from "./approvalList";

const call = (id: string, more = {}) => ({ id, expires_at: "2026-12-22T10:05:00Z", ...more });

describe("secondsLeft", () => {
  it("counts from the server's own number, whatever this computer's clock says", () => {
    const loadedAt = Date.parse("2031-01-01T00:00:00Z");
    expect(secondsLeft(call("a", { seconds_left: 252 }), loadedAt, loadedAt)).toBe(252);
    expect(secondsLeft(call("a", { seconds_left: 252 }), loadedAt, loadedAt + 2400)).toBe(250);
    expect(secondsLeft(call("a", { seconds_left: 1 }), loadedAt, loadedAt + 9000)).toBe(0);
  });

  it("uses the end time when the server sends no number", () => {
    const now = Date.parse("2026-12-22T10:04:10Z");
    expect(secondsLeft(call("a"), now, now)).toBe(50);
  });

  it("is written as minutes and seconds", () => {
    expect([252, 60, 9, 0].map(countdown)).toEqual(["4:12", "1:00", "9s", "0s"]);
  });
});

describe("newCalls", () => {
  it("announces nothing on the first load, then only calls not seen before", () => {
    const [a, b] = [call("a"), call("b")];
    expect(newCalls(null, [a])).toEqual([]);
    expect(newCalls(new Set(["a"]), [a, b])).toEqual([b]);
    expect(newCalls(new Set(["a", "b"]), [b])).toEqual([]);
  });
});

describe("answerError", () => {
  it("says a late answer came too late", () => {
    expect(answerError(Object.assign(new Error("pending approval not found"), { status: 404 }))).toBe("This call was already answered or timed out.");
  });
  it("shows other failures as they are", () => {
    expect(answerError(Object.assign(new Error("only an administrator can do that"), { status: 403 }))).toBe("only an administrator can do that");
    expect(answerError("offline")).toBe("offline");
  });
});
