import { useContext } from "react";
import { ArrowLeftIcon } from "lucide-react";

import { StatePage } from "@/components/StatePage";
import { Button } from "@/components/ui/button";
import { DashboardHistory, recoveryHref } from "@/lib/missingPage";

export function NotFoundPage({ fullScreen = false }: { fullScreen?: boolean }) {
  const history = useContext(DashboardHistory);
  const previous = history && history.previous !== history.hash ? history.previous : null;
  return (
    <StatePage
      kind="notFound"
      fullScreen={fullScreen}
      description="This page doesn't exist or is no longer available. Check the link or return to your dashboard."
      actions={
        <>
          <Button asChild variant="outline">
            <a href={recoveryHref(previous)}><ArrowLeftIcon /> Go back</a>
          </Button>
          <Button asChild>
            <a href="/">Back to dashboard</a>
          </Button>
        </>
      }
    />
  );
}
