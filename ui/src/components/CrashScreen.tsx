import { Component, type ReactNode } from "react";
import { RotateCwIcon } from "lucide-react";

import { StatePage } from "@/components/StatePage";
import { Button } from "@/components/ui/button";
import { crashReport, sendCrash, type CrashReport } from "@/lib/crashReport";
import { version } from "../../package.json";

export function CrashScreen({ reference, fullScreen }: { reference: string | null; fullScreen?: boolean }) {
  return (
    <StatePage
      kind="crashed"
      fullScreen={fullScreen}
      actions={
        <Button type="button" onClick={() => window.location.reload()}>
          <RotateCwIcon /> Reload
        </Button>
      }
      details={reference ? `Reference ${reference}` : undefined}
    />
  );
}

interface State {
  crashed: boolean;
  reference: string | null;
  resetKey: string;
}

/**
 * Shows the crash screen in place of `children` that threw while rendering,
 * and reports it. Opening another page (`resetKey`) tries again.
 */
export class CrashBoundary extends Component<
  { resetKey?: string; fullScreen?: boolean; send: (report: CrashReport) => Promise<unknown>; children: ReactNode },
  State
> {
  state: State = { crashed: false, reference: null, resetKey: this.props.resetKey ?? "" };

  static getDerivedStateFromError(): Pick<State, "crashed" | "reference"> {
    return { crashed: true, reference: null };
  }

  static getDerivedStateFromProps({ resetKey = "" }: { resetKey?: string }, state: State): State | null {
    return resetKey === state.resetKey ? null : { crashed: false, reference: null, resetKey };
  }

  componentDidCatch(error: unknown) {
    const at = this.state.resetKey;
    void sendCrash(this.props.send, crashReport(error, window.location.hash, version)).then((reference) => {
      // Not for a page opened since.
      if (reference) this.setState((s) => (s.crashed && s.resetKey === at ? { ...s, reference } : s));
    });
  }

  render() {
    return this.state.crashed ? (
      <CrashScreen reference={this.state.reference} fullScreen={this.props.fullScreen} />
    ) : (
      this.props.children
    );
  }
}
