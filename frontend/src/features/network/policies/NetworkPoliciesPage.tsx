import { useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Check, Plus } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { networkQueries, useGatewayStatuses } from "@/api/queries/network";
import { ActionNotice } from "@/components/common/ActionNotice";
import { useNetworkHousehold } from "@/features/network/access/networkScope";
import { PageLoading } from "@/features/network/components/PageLoading";
import { QueryError } from "@/features/network/components/QueryError";
import { SettingsPageHeader } from "@/features/settings/components/SettingsLayout";
import { AssignRevisionDialog } from "./AssignRevisionDialog";
import { PolicyApprovals } from "./PolicyApprovals";
import { PolicyComposer } from "./PolicyComposer";
import { PolicyHistoryCard } from "./PolicyHistoryCard";
import { RulesInUse } from "./RulesInUse";

const PAGE_SIZE = 10;

/** The saved policy revisions, the rules in use, and the form for writing a new revision. */
export function NetworkPoliciesPage() {
  const household = useNetworkHousehold();
  const [limit, setLimit] = useState(PAGE_SIZE);
  const [composing, setComposing] = useState(false);
  const [savedRevision, setSavedRevision] = useState<number | null>(null);
  const [assigning, setAssigning] = useState(false);
  const policies = useQuery({
    ...networkQueries.policies(household.id, { limit }),
    placeholderData: keepPreviousData,
  });
  const gateways = useGatewayStatuses(household.id);

  const header = (
    <SettingsPageHeader
      title="Policies"
      actions={
        policies.data && !composing ? (
          <Button size="sm" onClick={() => setComposing(true)}>
            <Plus /> New revision
          </Button>
        ) : null
      }
    />
  );
  if (policies.isPending || policies.isError) {
    return (
      <div className="space-y-6">
        {header}
        {policies.isPending ? (
          <PageLoading />
        ) : (
          <QueryError
            title="Policies"
            error={policies.error}
            scope="network_admin"
            onRetry={() => void policies.refetch()}
          />
        )}
        <RulesInUse />
      </div>
    );
  }

  const versions = [...policies.data.policies].sort((a, b) => b.revision - a.revision);
  const saved = (revision: number) => {
    setComposing(false);
    setSavedRevision(revision);
  };
  return (
    <div className="space-y-6">
      {header}
      {savedRevision === null ? null : (
        <ActionNotice
          tone="info"
          icon={<Check />}
          title={`Saved revision ${savedRevision}`}
          action={
            <>
              <Button size="sm" onClick={() => setAssigning(true)}>
                Assign
              </Button>
              <Button variant="ghost" size="sm" onClick={() => setSavedRevision(null)}>
                Later
              </Button>
            </>
          }
        >
          Assign it to a gateway to start using it.
        </ActionNotice>
      )}
      {composing ? (
        <PolicyComposer
          household={household.id}
          timezone={household.timezone}
          latest={versions[0]}
          onSaved={saved}
          onClose={() => setComposing(false)}
        />
      ) : null}
      <PolicyHistoryCard
        household={household.id}
        versions={versions}
        statuses={gateways.statuses}
        statesKnown={!gateways.isError}
        hasMore={versions.length >= limit}
        loadingMore={policies.isFetching}
        onLoadMore={() => setLimit((n) => n + PAGE_SIZE)}
        onSaved={saved}
      />
      <RulesInUse />
      <PolicyApprovals household={household.id} onSaved={saved} />
      {assigning && savedRevision !== null ? (
        <AssignRevisionDialog
          household={household.id}
          revision={savedRevision}
          statuses={gateways.statuses}
          onAssigned={() => setSavedRevision(null)}
          onClose={() => setAssigning(false)}
        />
      ) : null}
    </div>
  );
}
