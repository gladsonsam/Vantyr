import { Info } from "lucide-react";
import { Alert, AlertTitle } from "@vantyr/ui/components/alert";
import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, errorText } from "@/api";
import { ruleKeys, ruleQueries } from "@/api/queries/rules";
import type { AgentInfo, AppBlockRule } from "@/api/types";
import { capabilityAvailable } from "@/features/agent-detail/lib/agentCapabilities";
import { useInternetBlocker } from "@/features/remote/hooks/useInternetBlocker";
import { AppBlockModal } from "./AppBlockModal";
import { AppRulesSection, DeleteRuleDialog, InternetNotice } from "./BlockingSections";

interface ControlTabProps {
  agentId: string;
  agentName: string;
  isAdmin: boolean;
  agentInfo?: AgentInfo | null;
}

const NO_RULES: AppBlockRule[] = [];

const toRules = (r: { rules: AppBlockRule[] }) => r.rules;

/** Blocking: the apps that are closed on this device (admins only). Internet is in the header. */
export function ControlTab({ agentId, agentName, isAdmin, agentInfo }: ControlTabProps) {
  const queryClient = useQueryClient();
  // Same key as the internet switch in the device header, which is where it is changed.
  const netQuery = useQuery(ruleQueries.internetBlocked(agentId));
  const blocker = useInternetBlocker(
    agentId,
    netQuery.data?.blocked ? netQuery.data.source : null,
    isAdmin,
  );

  const rulesQuery = useQuery({ ...ruleQueries.appBlockRulesForAgent(agentId), select: toRules });
  const rules = rulesQuery.data ?? NO_RULES;
  // Toggle/delete failures; cleared when the list is reloaded (another agent, or a rule was added).
  const [mutationErr, setMutationErr] = useState<string | null>(null);
  const [errAgentId, setErrAgentId] = useState(agentId);
  if (agentId !== errAgentId) {
    setErrAgentId(agentId);
    setMutationErr(null);
  }
  const rulesErr = mutationErr ?? (rulesQuery.error ? errorText(rulesQuery.error) : null);
  const [showModal, setShowModal] = useState(false);
  const [deletingRule, setDeletingRule] = useState<AppBlockRule | null>(null);

  const reloadRules = () => {
    setMutationErr(null);
    void queryClient.invalidateQueries({ queryKey: ruleKeys.appBlockRules() });
  };

  /** Patch this agent's cached rule list after the server confirmed a change. */
  const patchRules = (forAgent: string, update: (rules: AppBlockRule[]) => AppBlockRule[]) =>
    queryClient.setQueryData(
      ruleQueries.appBlockRulesForAgent(forAgent).queryKey,
      (prev) => prev && { ...prev, rules: update(prev.rules) },
    );

  const toggle = useMutation({
    mutationFn: (vars: { agentId: string; rule: AppBlockRule }) =>
      api.appBlockRulesUpdate(vars.rule.id, { enabled: !vars.rule.enabled }),
    onSuccess: (_, { agentId: forAgent, rule }) =>
      patchRules(forAgent, (prev) =>
        prev.map((r) => (r.id === rule.id ? { ...r, enabled: !r.enabled } : r)),
      ),
    onError: (e) => setMutationErr(errorText(e)),
  });
  const togglingId = toggle.isPending ? toggle.variables.rule.id : null;

  const remove = useMutation({
    mutationFn: (vars: { agentId: string; rule: AppBlockRule }) =>
      api.appBlockRulesDelete(vars.rule.id),
    onSuccess: (_, { agentId: forAgent, rule }) =>
      patchRules(forAgent, (prev) => prev.filter((r) => r.id !== rule.id)),
    onError: (e) => setMutationErr(errorText(e)),
    onSettled: () => setDeletingRule(null),
  });
  const deletingId = remove.isPending ? remove.variables.rule.id : null;

  if (!isAdmin) {
    return (
      <Alert>
        <Info />
        <AlertTitle>Admin only.</AlertTitle>
      </Alert>
    );
  }

  const appBlockAvailable = capabilityAvailable(agentInfo, "app_blocking");

  return (
    <div className="flex flex-col gap-4">
      <InternetNotice
        failed={netQuery.isError}
        blocker={blocker}
        info={agentInfo}
        onReload={() => void netQuery.refetch()}
      />

      <AppRulesSection
        agentId={agentId}
        loading={rulesQuery.isFetching}
        rules={rules}
        available={appBlockAvailable}
        info={agentInfo}
        error={rulesErr}
        togglingId={togglingId}
        deletingId={deletingId}
        onReload={reloadRules}
        onAdd={() => setShowModal(true)}
        onToggle={(rule) => toggle.mutate({ agentId, rule })}
        onAskDelete={setDeletingRule}
      />

      <AppBlockModal
        visible={showModal}
        agentId={agentId}
        agentName={agentName}
        onDismiss={() => setShowModal(false)}
        onCreated={reloadRules}
      />

      <DeleteRuleDialog
        rule={deletingRule}
        deleting={deletingId !== null}
        onCancel={() => setDeletingRule(null)}
        onConfirm={(rule) => remove.mutate({ agentId, rule })}
      />
    </div>
  );
}
