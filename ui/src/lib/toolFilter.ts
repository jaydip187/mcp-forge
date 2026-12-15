import type { ProjectSettings, Tool } from "@/types";
import { hiddenReason } from "./visibility";

export type ToolFilter = "all" | "visible" | "hidden" | "approval";

function keep(t: Tool, s: ProjectSettings, f: ToolFilter): boolean {
  switch (f) {
    case "all":
      return true;
    case "visible":
      return hiddenReason(t, s) === null;
    case "hidden":
      return hiddenReason(t, s) !== null;
    case "approval":
      return t.require_approval;
  }
}

/** What a tool is searched by: its name, description and, for HTTP tools, its path. */
function haystack(t: Tool): string {
  const path = t.kind.type === "http" ? t.kind.path_template : "";
  return `${t.name}\n${t.description ?? ""}\n${path}`.toLowerCase();
}

/** The tools the Tools tab shows for a filter and a search. */
export function filterTools(tools: Tool[], s: ProjectSettings, f: ToolFilter, q: string): Tool[] {
  const needle = q.trim().toLowerCase();
  return tools.filter((t) => keep(t, s, f) && (!needle || haystack(t).includes(needle)));
}

/** How many tools each filter keeps, for the counts on the filter buttons. */
export function toolCounts(tools: Tool[], s: ProjectSettings): Record<ToolFilter, number> {
  return {
    all: tools.length,
    visible: tools.filter((t) => keep(t, s, "visible")).length,
    hidden: tools.filter((t) => keep(t, s, "hidden")).length,
    approval: tools.filter((t) => keep(t, s, "approval")).length,
  };
}
