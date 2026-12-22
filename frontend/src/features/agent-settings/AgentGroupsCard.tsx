import { useMemo, useRef, useState } from "react";
import { useMutation, useQueries, useQueryClient } from "@tanstack/react-query";
import { api, errorText } from "@/api";
import { groupKeys, groupQueries } from "@/api/queries/groups";
import type { AgentGroup, AgentGroupMembership } from "@/api/types";
import { Alert, AlertDescription } from "@vantyr/ui/components/alert";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { notify } from "@/app/providers/notifications";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsCardBody, SettingsSection } from "@/features/settings/components/SettingsLayout";

const NO_GROUPS: AgentGroup[] = [];
const NO_MEMBERS: AgentGroupMembership[] = [];

type MembershipChange = { action: "add" | "remove"; groupId: string };

/** The groups this agent belongs to (it inherits their alert rules); admins add and remove it. */
export function AgentGroupsCard({
  agentId,
  onOpenAgentGroups,
}: {
  agentId: string;
  onOpenAgentGroups?: () => void;
}) {
  const queryClient = useQueryClient();
  const [memberGroupsQuery, allGroupsQuery] = useQueries({
    queries: [groupQueries.forAgent(agentId), groupQueries.list()],
  });
  const groupsFailure = memberGroupsQuery.error ?? allGroupsQuery.error;
  const memberGroups = usableMembership(memberGroupsQuery.data?.groups, groupsFailure);
  const allGroups = allGroupsQuery.data?.groups ?? NO_GROUPS;
  const memberRows = memberGroups ?? NO_MEMBERS;
  const loading = memberGroupsQuery.isFetching || allGroupsQuery.isFetching;
  const [addGroupPick, setAddGroupPick] = useState<string>("");

  const change = useMutation({
    mutationFn: async ({ action, groupId }: MembershipChange) => {
      if (action === "add") await api.agentGroupMembersAdd(groupId, { agent_ids: [agentId] });
      else await api.agentGroupMemberRemove(groupId, agentId);
    },
    onSuccess: (_res, { action }) => {
      if (action === "add") setAddGroupPick("");
      notify.success(action === "add" ? "Added to the group" : "Removed from the group");
      // Membership changes also move the member counts shown on the Groups page.
      void queryClient.invalidateQueries({ queryKey: groupKeys.all });
    },
  });
  const busy = change.isPending;
  const error = change.error ?? groupsFailure;
  // A removed row takes its button with it, so focus moves to the card title instead of the page.
  const titleRef = useRef<HTMLSpanElement>(null);

  const addableGroupOptions = useMemo(() => {
    const inSet = new Set(memberRows.map((g) => g.id));
    return [...allGroups]
      .filter((g) => !inSet.has(g.id))
      .sort((a, b) => a.name.localeCompare(b.name))
      .map((g) => ({ label: g.name, value: g.id }));
  }, [allGroups, memberRows]);

  return (
    <SettingsSection
      title={
        <span ref={titleRef} tabIndex={-1} className="outline-none">
          Groups
        </span>
      }
      help="This device gets the alert rules of every group it is in."
      action={
        onOpenAgentGroups ? (
          <Button variant="outline" size="sm" disabled={busy} onClick={() => onOpenAgentGroups()}>
            Manage groups
          </Button>
        ) : undefined
      }
    >
      {error && (
        <SettingsCardBody>
          <Alert variant="destructive">
            <AlertDescription>{errorText(error)}</AlertDescription>
          </Alert>
        </SettingsCardBody>
      )}
      {loading && memberGroups === null ? (
        <p
          role="status"
          className="flex items-center gap-2 px-5 py-4 text-sm text-muted-foreground"
        >
          <Spinner /> Loading…
        </p>
      ) : (
        <>
          {memberGroups?.length === 0 ? <SectionEmpty>Not in any group</SectionEmpty> : null}
          {memberRows.map((group) => (
            <MemberRow
              key={group.id}
              group={group}
              busy={busy}
              onRemove={() =>
                change.mutate(
                  { action: "remove", groupId: group.id },
                  { onSuccess: () => titleRef.current?.focus() },
                )
              }
            />
          ))}
          <AddToGroup
            options={addableGroupOptions}
            pick={addGroupPick}
            onPick={setAddGroupPick}
            busy={busy}
            adding={busy && change.variables?.action === "add"}
            onAdd={(groupId) => change.mutate({ action: "add", groupId })}
          />
        </>
      )}
    </SettingsSection>
  );
}

function usableMembership<T>(rows: T[] | undefined, failure: unknown): T[] | null {
  return failure ? null : (rows ?? null);
}

function MemberRow({
  group,
  busy,
  onRemove,
}: {
  group: AgentGroupMembership;
  busy: boolean;
  onRemove: () => void;
}) {
  return (
    <div className="flex min-h-12 items-center gap-4 px-5 py-2 text-sm">
      <span className="min-w-0 flex-1 truncate font-medium">{group.name}</span>
      <span className="hidden min-w-0 flex-1 truncate text-muted-foreground sm:block">
        {group.description?.trim()}
      </span>
      <Button
        variant="ghost"
        size="sm"
        aria-label={`Remove from ${group.name}`}
        disabled={busy}
        onClick={onRemove}
      >
        Remove
      </Button>
    </div>
  );
}

function AddToGroup({
  options,
  pick,
  onPick,
  busy,
  adding,
  onAdd,
}: {
  options: { label: string; value: string }[];
  pick: string;
  onPick: (groupId: string) => void;
  busy: boolean;
  adding: boolean;
  onAdd: (groupId: string) => void;
}) {
  // Nothing left to join: an empty picker would only be in the way.
  if (options.length === 0) return null;
  return (
    <div className="flex items-center gap-2 px-5 py-3">
      <Select value={pick} onValueChange={(value) => onPick(value ?? "")} disabled={busy}>
        <SelectTrigger aria-label="Add to a group" className="h-9 min-w-0 flex-1 sm:max-w-xs">
          <SelectValue placeholder="Add to a group" />
        </SelectTrigger>
        <SelectContent>
          {options.map((o) => (
            <SelectItem key={o.value} value={o.value}>
              {o.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <Button variant="outline" disabled={!pick || busy} onClick={() => onAdd(pick)}>
        {adding && <Spinner />} Add
      </Button>
    </div>
  );
}
