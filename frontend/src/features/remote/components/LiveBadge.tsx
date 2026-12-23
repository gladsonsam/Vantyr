import { useQuery } from "@tanstack/react-query";
import { agentQueries } from "@/api/queries/agents";
import { screenUnchangedSince } from "@/features/remote/lib/screenAge";

const CHECK_MS = 10_000;

/**
 * Says the picture is live, or since when it is the same. A device only sends what changes, so an
 * old picture usually means nobody is using it. Mounted only while someone watches; a server that
 * can't tell is asked once and the picture just reads as live.
 */
export function LiveBadge({ agentId }: { agentId: string }) {
  const age = useQuery({
    ...agentQueries.screenAge(agentId),
    refetchInterval: (query) => (query.state.error ? false : CHECK_MS),
    retry: false,
    staleTime: 0,
    gcTime: 0,
  });
  const since = age.isError
    ? null
    : screenUnchangedSince(age.data?.captured_at ?? null, age.dataUpdatedAt);
  return (
    <span className="remote-live-badge">
      {since === null ? "Live" : `No change since ${since}`}
    </span>
  );
}
