import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { createOnlineWatcher } from "./online";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("createOnlineWatcher", () => {
  test("reports going offline, then back online", async () => {
    const answers = [false, true];
    const w = createOnlineWatcher(async () => answers.shift() ?? true, 5000);
    const seen: boolean[] = [];
    const stop = w.subscribe((on) => seen.push(on));
    await vi.advanceTimersByTimeAsync(5000);
    await vi.advanceTimersByTimeAsync(5000);
    expect(seen).toEqual([false, true]);
    stop();
  });

  test("retryNow probes straight away", async () => {
    let calls = 0;
    const w = createOnlineWatcher(async () => (calls++, false), 5000);
    const seen: boolean[] = [];
    const stop = w.subscribe((on) => seen.push(on));
    w.retryNow();
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toBe(1);
    expect(seen).toEqual([false]);
    stop();
  });

  test("unsubscribing stops the probes", async () => {
    let calls = 0;
    const w = createOnlineWatcher(async () => (calls++, true), 5000);
    const stop = w.subscribe(() => {});
    stop();
    await vi.advanceTimersByTimeAsync(20000);
    expect(calls).toBe(0);
  });
});
