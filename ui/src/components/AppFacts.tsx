import { Alert, AlertDescription } from "@/components/ui/alert";
import type { ConsentInfo } from "@/types";

/** What the consent page says about the app that asks, and where it leads. */
export function AppFacts({ info, username, action }: { info: ConsentInfo; username?: string; action?: React.ReactNode }) {
  return (
    <>
      {info.local && (
        <Alert className="mb-[18px]">
          <AlertDescription>This sends you back to an app on this computer. Allow it only if you just started connecting it.</AlertDescription>
        </Alert>
      )}
      <dl className="mb-5 divide-y rounded-[10px] border bg-white">
        {username && <Fact name="Signed in as" value={username} action={action} />}
        <Fact name="Server" value={info.project.name} note={`/mcp/${info.project.slug}`} />
        {info.app_site && <Fact name="App's site" value={info.app_site} />}
        <Fact name="Sends you back to" value={info.redirect_host} />
      </dl>
    </>
  );
}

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
