import { useEffect, useState } from "react";

import { api, ApiError, auth } from "@/api";
import { AuthLayout, AuthSteps } from "@/components/AuthLayout";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import type { ConsentInfo, User } from "@/types";

type Problem = "expired" | "no-access" | { message: string };

/** An app (e.g. a claude.ai connector) asks to use one project's tools; the
 * signed-in person decides. Looks like the hosted page in `oauth.rs`. */
export function ConsentPage({ requestId, user, onSignedOut }: { requestId: string; user: User | null; onSignedOut: () => void }) {
  const [info, setInfo] = useState<ConsentInfo | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api
      .oauthRequest(requestId)
      .then(setInfo)
      .catch((e) => setProblem(e instanceof ApiError && e.status === 404 ? "expired" : e instanceof ApiError && e.status === 403 ? "no-access" : { message: said(e) }));
  }, [requestId]);

  async function answer(allow: boolean) {
    setBusy(true);
    setProblem(null);
    try {
      const { redirect } = await (allow ? api.oauthApprove(requestId) : api.oauthDeny(requestId));
      // Back to the app, which finishes connecting.
      window.location.assign(redirect);
    } catch (e) {
      setBusy(false);
      setProblem({ message: said(e) });
    }
  }

  // The request stays open: signing in again comes back to this page.
  async function switchAccount() {
    setBusy(true);
    try {
      await auth.logout();
      onSignedOut();
    } catch (e) {
      setBusy(false);
      setProblem({ message: said(e) });
    }
  }
  const switchButton = user && (
    <button type="button" disabled={busy} onClick={() => void switchAccount()} className="rounded-sm font-medium text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring">
      Switch account
    </button>
  );
  const home = (
    <Button asChild size="lg" className="w-full">
      <a href="#/">Go to your projects</a>
    </Button>
  );

  if (problem === "expired")
    return (
      <AuthLayout
        title="This request has expired"
        description="Requests last 10 minutes and work once."
        help={[{ title: "Already connected?", text: "Check the project's Connect tab." }]}
      >
        <AuthSteps steps={[{ title: "Go back to your app", text: "Open Claude, ChatGPT or the app you use and connect again." }]} />
        {home}
      </AuthLayout>
    );
  if (problem === "no-access")
    return (
      <AuthLayout
        title="You can't use this server"
        description={
          <>
            {user && (
              <>
                You're signed in as <b className="font-semibold text-foreground">{user.username}</b>.{" "}
              </>
            )}
            Connecting an app to this project needs write access to it.
          </>
        }
        help={[{ title: "Wrong account?", text: "Switch to the one your administrator set up." }]}
      >
        <AuthSteps steps={[{ title: "Ask your administrator", text: "They can give you access on the Users page." }, { title: "Then connect again", text: "Start from your app." }]} />
        {home}
        <p className="mt-4 text-sm">{switchButton}</p>
      </AuthLayout>
    );

  const failed = problem && (
    <Alert variant="destructive" className="mb-[18px]">
      <AlertDescription>{problem.message}</AlertDescription>
    </Alert>
  );
  if (!info)
    return (
      <AuthLayout title="Connect an app" help={[]}>
        {failed || <Skeleton className="h-64 w-full" />}
      </AuthLayout>
    );
  return (
    <AuthLayout
      title={`Allow ${info.client_name} to use your tools?`}
      description={
        <>
          It wants to use <b className="font-semibold text-foreground">{info.project.name}</b> as you.
        </>
      }
      help={[
        { title: "Don't know this app?", text: "Choose Deny. Nothing is shared." },
        { title: "Changed your mind later?", text: "Disconnect it under the project's Connect tab." },
      ]}
    >
      {failed}
      <dl className="mb-5 divide-y rounded-[10px] border bg-white">
        {user && <Fact name="Signed in as" value={user.username} action={switchButton} />}
        <Fact name="Server" value={info.project.name} note={`/mcp/${info.project.slug}`} />
        <Fact name="Sends you back to" value={info.redirect_host} />
      </dl>
      <ul className="mb-5 list-disc space-y-1 pl-[18px] text-sm text-muted-foreground">
        <li>It can list and call every tool agents can see in this project, the same as a full access key.</li>
        <li>Tools that need approval still wait for one.</li>
      </ul>
      <div className="grid grid-cols-2 gap-2.5">
        <Button size="lg" disabled={busy} onClick={() => void answer(true)}>
          Allow
        </Button>
        <Button size="lg" variant="outline" disabled={busy} onClick={() => void answer(false)} className="bg-white">
          Deny
        </Button>
      </div>
    </AuthLayout>
  );
}

const said = (e: unknown) => (e instanceof Error ? e.message : String(e));

function Fact({ name, value, note, action }: { name: string; value: string; note?: string; action?: React.ReactNode }) {
  return (
    <div className="px-3.5 py-2.5">
      <dt className="text-[12.5px] text-muted-foreground">{name}</dt>
      <dd className="flex items-baseline gap-3 font-medium">
        <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
          {value} {note && <small className="text-[13px] font-normal text-muted-foreground">{note}</small>}
        </span>
        {action && <span className="shrink-0 text-[13px]">{action}</span>}
      </dd>
    </div>
  );
}
