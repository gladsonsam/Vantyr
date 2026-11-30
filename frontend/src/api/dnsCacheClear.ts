import type { DnsCacheClearResult, DnsCacheClearView, DnsStatusView } from "@/api/types";

/**
 * Where one gateway's cache clear stands, from the evidence it reported. Every step is separate
 * evidence: "queued" means only that the server recorded the request. An acknowledgement is the
 * gateway's own statement (there is no count of entries cleared), and expiry without one is not success.
 */
export type DnsCacheClearOutcome =
  "acknowledged" | "expired" | "attempted" | "delivered" | "queued";

export function dnsCacheClearOutcome(
  view: DnsCacheClearView,
  now: number = Date.now(),
): DnsCacheClearOutcome {
  if (view.acked_at) return "acknowledged";
  if (new Date(view.expires_at).getTime() <= now) return "expired";
  if (view.attempted_at) return "attempted";
  if (view.delivered_at) return "delivered";
  return "queued";
}

/** True while a clear could still be acknowledged: not acknowledged and not yet expired. */
export function isDnsCacheClearLive(view: DnsCacheClearView, now: number = Date.now()): boolean {
  const outcome = dnsCacheClearOutcome(view, now);
  return outcome !== "acknowledged" && outcome !== "expired";
}

export function hasLiveDnsCacheClear(status: DnsStatusView | undefined): boolean {
  return (status?.gateways ?? []).some((g) => g.cache_clear && isDnsCacheClearLive(g.cache_clear));
}

/** A queued request stays trackable until its token expires, whether or not any gateway has reported it. */
export function isDnsCacheClearRequestLive(
  request: DnsCacheClearResult | null | undefined,
  now: number = Date.now(),
): boolean {
  return !!request && new Date(request.expires_at).getTime() > now;
}
