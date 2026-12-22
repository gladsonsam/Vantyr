import { useMemo, useState } from "react";
import { Plus, Search, Users, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@vantyr/ui/components/input-group";
import { Skeleton } from "@vantyr/ui/components/skeleton";
import type { AgentGroup } from "@/api/types";
import { EmptyState } from "@/components/common/EmptyState";
import { LoadFailedCard } from "@/components/common/LoadFailedCard";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { GroupList, type GroupAction } from "./GroupList";

/** The search box appears once there are enough groups for it to help. */
const SEARCH_FROM = 6;

interface GroupsContentProps {
  groups: AgentGroup[];
  /** The first load is still running. */
  loading: boolean;
  /** The list failed to load and there is nothing older to show. */
  loadError: string | null;
  onRetry: () => void;
  ruleCounts: Map<string, number> | null;
  onCreate: () => void;
  onAction: (group: AgentGroup, action: GroupAction) => void;
}

/** Whichever of loading, failed, empty, no-match or the list applies. */
export function GroupsContent({
  groups,
  loading,
  loadError,
  onRetry,
  ruleCounts,
  onCreate,
  onAction,
}: GroupsContentProps) {
  const [search, setSearch] = useState("");
  const needle = search.trim().toLowerCase();
  const shown = useMemo(
    () =>
      needle
        ? groups.filter(
            (g) =>
              g.name.toLowerCase().includes(needle) || g.description.toLowerCase().includes(needle),
          )
        : groups,
    [groups, needle],
  );

  if (loadError)
    return <LoadFailedCard message="Couldn’t load groups" detail={loadError} onRetry={onRetry} />;
  if (loading) return <Skeleton aria-label="Loading groups" className="h-48 w-full rounded-xl" />;
  if (groups.length === 0) {
    return (
      <EmptyState
        title="No groups yet"
        icon={<Users />}
        iconVariant="icon"
        action={
          <Button onClick={onCreate}>
            <Plus /> Create group
          </Button>
        }
      />
    );
  }
  return (
    <SectionCard rows label="Groups">
      {(groups.length >= SEARCH_FROM || needle) && (
        <div className="px-5 py-3">
          <InputGroup className="h-9 sm:max-w-64">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              aria-label="Search groups"
              placeholder="Search"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
            />
            {search && (
              <InputGroupAddon align="inline-end">
                <InputGroupButton
                  size="icon-xs"
                  aria-label="Clear search"
                  onClick={() => setSearch("")}
                >
                  <X />
                </InputGroupButton>
              </InputGroupAddon>
            )}
          </InputGroup>
        </div>
      )}
      {shown.length === 0 ? (
        <SectionEmpty>Nothing matches “{search.trim()}”</SectionEmpty>
      ) : (
        <GroupList groups={shown} ruleCounts={ruleCounts} onAction={onAction} />
      )}
    </SectionCard>
  );
}
