import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { toast } from "sonner";

import { newCalls, type WaitingCall } from "@/lib/approvalList";

/** How often the UI checks for calls waiting for approval. */
const POLL_MS = 3000;

/** Where waiting calls come from: self-hosted, the operator's dashboard or the tenant portal. */
export interface ApprovalsSource {
  list: () => Promise<WaitingCall[]>;
  answer: (id: string, approve: boolean) => Promise<unknown>;
  /** The Approvals page's hash route. */
  page: string;
}

interface ApprovalsState {
  /** Null until the first list arrives. */
  pending: WaitingCall[] | null;
  /** When `pending` arrived. */
  loadedAt: number;
  /** Why the last check failed; `pending` is then what was last known. */
  error: string | null;
  reload: () => Promise<void>;
  answer: ApprovalsSource["answer"];
}

const Ctx = createContext<ApprovalsState | null>(null);

/** Keeps the list of calls waiting for approval fresh, and toasts new ones. `source` must not change. */
export function ApprovalsProvider({ source, children }: { source: ApprovalsSource; children: ReactNode }) {
  const [state, setState] = useState<Pick<ApprovalsState, "pending" | "loadedAt" | "error">>({ pending: null, loadedAt: 0, error: null });
  const seen = useRef<Set<string> | null>(null);
  const lastAsked = useRef(0);

  const reload = useCallback(async () => {
    const asked = ++lastAsked.current;
    try {
      const list = await source.list();
      // A slow answer must not bring back a call that was answered since.
      if (asked !== lastAsked.current) return;
      for (const p of newCalls(seen.current, list)) {
        const from = p.asked_by ?? p.client;
        toast(`${p.tool_name} is waiting for approval`, {
          description: `${p.project_name}${from ? ` · ${from}` : ""}`,
          action: { label: "Review", onClick: () => (window.location.hash = source.page) },
        });
      }
      seen.current = new Set(list.map((p) => p.id));
      setState({ pending: list, loadedAt: Date.now(), error: null });
    } catch (e) {
      if (asked === lastAsked.current) setState((s) => ({ ...s, error: e instanceof Error ? e.message : String(e) }));
    }
  }, [source]);

  useEffect(() => {
    let timer: number | undefined;
    let live = true;
    // One check at a time, however slow the server is.
    const next = async () => {
      await reload();
      if (live) timer = window.setTimeout(() => void next(), POLL_MS);
    };
    void next();
    return () => {
      live = false;
      lastAsked.current++;
      window.clearTimeout(timer);
    };
  }, [reload]);

  return <Ctx.Provider value={{ ...state, reload, answer: source.answer }}>{children}</Ctx.Provider>;
}

export function useApprovals(): ApprovalsState {
  const v = useContext(Ctx);
  if (!v) throw new Error("useApprovals outside ApprovalsProvider");
  return v;
}
