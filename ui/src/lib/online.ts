import { useEffect, useState } from "react";

export interface OnlineWatcher {
  subscribe(fn: (online: boolean) => void): () => void;
  retryNow(): void;
}

/**
 * Asks `probe` every `intervalMs` whether the server answers, and tells
 * subscribers when that changes. Probes run only while someone listens.
 */
export function createOnlineWatcher(probe: () => Promise<boolean>, intervalMs = 5000): OnlineWatcher {
  const subs = new Set<(online: boolean) => void>();
  let last: boolean | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;

  async function check() {
    let on: boolean;
    try {
      on = await probe();
    } catch {
      on = false;
    }
    // Online is the assumed state, so the first answer is news only when it's bad.
    if (on !== (last ?? true)) subs.forEach((fn) => fn(on));
    last = on;
  }

  return {
    subscribe(fn) {
      subs.add(fn);
      if (!timer) timer = setInterval(() => void check(), intervalMs);
      return () => {
        subs.delete(fn);
        if (subs.size === 0 && timer) {
          clearInterval(timer);
          timer = null;
        }
      };
    },
    retryNow() {
      void check();
    },
  };
}

// Any HTTP answer means the server is up; only a failed fetch means it isn't.
// The page's own address works under every base path (the console's too).
const watcher = createOnlineWatcher(async () => {
  await fetch(window.location.pathname, { method: "HEAD", cache: "no-store" });
  return true;
});

/** Whether the server answers right now; checked every 5 seconds. */
export function useOnline(): { online: boolean; retryNow: () => void } {
  const [online, setOnline] = useState(true);
  useEffect(() => watcher.subscribe(setOnline), []);
  return { online, retryNow: watcher.retryNow };
}
