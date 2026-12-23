import { useEffect, useRef, useState } from "react";

/** The page that must be asked before the dashboard moves on. */
let holder: { here: string; ask: (to: string) => void } | null = null;

/** Until released, moves away from the current address call `ask` instead. */
export function holdMoves(ask: (to: string) => void): () => void {
  const mine = { here: window.location.hash, ask };
  holder = mine;
  return () => {
    if (holder === mine) holder = null;
  };
}

/** For the app's `hashchange` listener: whether to ignore this move. (A
 * second listener can't stop the first; they run in the order added.) */
export function moveHeld(): boolean {
  const to = window.location.hash;
  if (!holder || to === holder.here) return false;
  window.history.pushState(null, "", holder.here);
  holder.ask(to || "#/");
  return true;
}

/** While `dirty`, holds a move to another page until the person decides.
 * Closing or reloading the tab asks in the browser's own words. */
export function useLeaveGuard(dirty: boolean): { leaving: string | null; stay: () => void; leave: () => void } {
  const [leaving, setLeaving] = useState<string | null>(null);
  const release = useRef(() => {});
  useEffect(() => {
    if (!dirty) return;
    release.current = holdMoves(setLeaving);
    const onUnload = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", onUnload);
    return () => {
      release.current();
      window.removeEventListener("beforeunload", onUnload);
    };
  }, [dirty]);
  return {
    leaving,
    stay: () => setLeaving(null),
    leave: () => {
      release.current();
      setLeaving(null);
      if (leaving) window.location.hash = leaving;
    },
  };
}
