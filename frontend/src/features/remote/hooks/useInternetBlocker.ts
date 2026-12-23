import { useQuery } from "@tanstack/react-query";
import { groupQueries } from "@/api/queries/groups";
import { ruleQueries } from "@/api/queries/rules";
import { internetBlocker, type InternetBlocker } from "@/features/remote/lib/blocking";

/**
 * The rule that keeps a device offline when it isn't the device's own switch. Rules are for admins,
 * so `canRead` keeps everyone else from asking.
 */
export function useInternetBlocker(
  agentId: string,
  source: string | null | undefined,
  canRead: boolean,
): InternetBlocker | null {
  const inherited = source === "all" || source === "group";
  const enabled = canRead && inherited;
  const rules = useQuery({ ...ruleQueries.internetBlockRules(), enabled });
  const groups = useQuery({
    ...groupQueries.forAgent(agentId),
    enabled: enabled && source === "group",
  });
  return inherited
    ? internetBlocker(source, rules.data?.rules ?? [], groups.data?.groups ?? [])
    : null;
}
