import { useState } from "react";
import { Search } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import type { DnsDesiredView, DnsGatewayStatus } from "@/api/types";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { AddListDialog } from "./BlockListDialogs";
import { BlockListHead, BlockListRow } from "./BlockListRow";
import type { DnsEditor } from "./dnsEditor";
import { listReport, useListRefresh } from "./listStatus";

/** Below this many lists, looking is quicker than searching. */
const SEARCH_FROM = 8;

/** Lists the household added itself. `suggested` ones already have their switch under What to block. */
export function DnsListsCard({
  householdId,
  desired,
  editor,
  gateways,
  suggested,
}: {
  householdId: string;
  desired: DnsDesiredView | null;
  editor: DnsEditor;
  gateways: DnsGatewayStatus[] | undefined;
  suggested: ReadonlySet<string>;
}) {
  const refresh = useListRefresh(householdId);
  const [query, setQuery] = useState("");
  const sources = (desired?.config.sources ?? []).filter((source) => !suggested.has(source.id));
  const needle = query.trim().toLowerCase();
  const shown = sources.filter((source) =>
    [source.id, source.metadata.title, source.metadata.publisher].some((text) =>
      text.toLowerCase().includes(needle),
    ),
  );
  return (
    <SettingsSection
      title="Your lists"
      action={
        <>
          {sources.length >= SEARCH_FROM ? (
            <div className="relative w-44">
              <Search
                className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                aria-label="Search lists"
                placeholder="Search"
                className="h-8 pl-8"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
          ) : null}
          <AddListDialog editor={editor} desired={desired} />
        </>
      }
    >
      {shown.length === 0 ? (
        <SectionEmpty>{sources.length ? "No lists match" : "None yet"}</SectionEmpty>
      ) : (
        <>
          <BlockListHead label="List" />
          {shown.map((source) => (
            <BlockListRow
              key={source.id}
              title={source.metadata.title}
              source={source}
              enabled={source.enabled}
              report={listReport(gateways, source.id)}
              desired={desired}
              editor={editor}
              refresh={refresh}
              onToggle={(enabled) =>
                void editor.run(
                  [{ op: "set_list", id: source.id, patch: { enabled } }],
                  desired?.config_version ?? 0,
                )
              }
            />
          ))}
        </>
      )}
    </SettingsSection>
  );
}
