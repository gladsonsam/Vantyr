import { parseReportedRevision, type GatewayObservation } from "@/api/queries/network";
import type {
  DnsReportedStatus,
  DnsReporter,
  DnsStatusView,
  NetworkDesiredPolicy,
  NetworkGateway,
} from "@/api/types";
import { listInUse, listProblem } from "@/features/network/dns/listStatus";

/** The server notes a gateway's calls at most once a minute, so a few missed ones mean trouble. */
const ONLINE_WINDOW_MS = 5 * 60_000;
/** A DNS gateway sends its status every few seconds. */
const REPORT_MAX_AGE_MS = 120_000;

export type GatewayState =
  | "current"
  | "updating"
  /** It refused the latest settings and keeps running the ones before. */
  | "failed"
  /** It is running, but not picking up its settings. */
  | "detached"
  | "silent"
  | "new"
  | "off"
  | "revoked";

const LOOK: Record<GatewayState, { label: string; tone: string }> = {
  current: { label: "Up to date", tone: "text-success" },
  updating: { label: "Updating", tone: "text-info" },
  failed: { label: "Couldn’t apply changes", tone: "text-destructive" },
  detached: { label: "Not picking up changes", tone: "text-warning" },
  silent: { label: "Not reporting", tone: "text-warning" },
  new: { label: "Never connected", tone: "text-muted-foreground" },
  off: { label: "Turned off", tone: "text-muted-foreground" },
  revoked: { label: "Revoked", tone: "text-destructive" },
};

export const gatewayLook = (state: GatewayState) => LOOK[state];

/** Everything known about one gateway. Leave out what the viewer may not read or was not loaded. */
export interface GatewayFacts {
  gateway?: Pick<NetworkGateway, "enabled" | "revoked_at" | "last_seen_at">;
  /** DNS gateways only: what it last said about its settings, and the version that is saved. */
  dns?: { status: DnsReportedStatus | null; saved: number | null };
  reporter?: DnsReporter;
  /** Its newest policy report, and the policy revision it should run. */
  observation?: GatewayObservation | null;
  desired?: NetworkDesiredPolicy | null;
}

export interface GatewayStatusView {
  state: GatewayState;
  label: string;
  /** Text colour class. */
  tone: string;
  /** Newest sign of life, however it arrived. */
  lastSeen: string | null;
  problem?: string;
}

const recent = (at: string | null | undefined, now: number, window: number) =>
  !!at && now - Date.parse(at) <= window;

function newest(times: (string | null | undefined)[]): string | null {
  return times
    .filter((at): at is string => !!at && Number.isFinite(Date.parse(at)))
    .reduce<string | null>((a, b) => (a && Date.parse(a) >= Date.parse(b) ? a : b), null);
}

function dnsState({ status, saved }: NonNullable<GatewayFacts["dns"]>, now: number): GatewayState {
  const wanted = saved ?? 0;
  if (status?.applied && status.applied.config_version >= wanted) return "current";
  if (!recent(status?.received_at, now, REPORT_MAX_AGE_MS))
    return wanted === 0 ? "current" : "detached";
  // Older gateways also put block list trouble here; it only counts when the settings are not in use.
  return status?.applied?.last_error ? "failed" : "updating";
}

function policyState(facts: GatewayFacts, now: number): { state: GatewayState; problem?: string } {
  const { observation, desired } = facts;
  const fresh = recent(observation?.reportedAt, now, ONLINE_WINDOW_MS);
  if (fresh && observation?.reportedFailure)
    return { state: "failed", problem: "It couldn’t use its policy." };
  if (!desired) return { state: "current" };
  if (parseReportedRevision(observation?.reportedAppliedRevision ?? null) === desired.revision)
    return { state: "current" };
  const cannotRead = observation && !observation.reportedCapabilities.includes("config-read");
  return {
    state: "updating",
    problem: cannotRead ? "It isn’t reading policies. Check what its token allows." : undefined,
  };
}

/**
 * The one answer to "how is this gateway doing", used wherever a gateway is shown. A block list that
 * would not download is not a gateway problem: it shows on that list.
 */
export function gatewayStatus(facts: GatewayFacts, now: number): GatewayStatusView {
  const { gateway, dns, reporter, observation } = facts;
  const lastSeen = newest([
    gateway?.last_seen_at,
    dns?.status?.received_at,
    reporter?.report_present ? reporter.last_reporter_report_at : null,
    observation?.reportedAt,
  ]);
  const view = (state: GatewayState, problem?: string): GatewayStatusView => ({
    state,
    ...LOOK[state],
    lastSeen,
    ...(problem ? { problem } : {}),
  });
  if (gateway?.revoked_at) return view("revoked");
  if (gateway && !gateway.enabled) return view("off");
  if (!lastSeen) return view("new");
  if (!recent(lastSeen, now, ONLINE_WINDOW_MS)) return view("silent");
  // A DNS gateway goes by its DNS settings alone, which every page can read. Its policy report is only
  // loaded on some pages, so trouble there is a note and never changes the state.
  if (dns)
    return view(dnsState(dns, now), observation ? policyState(facts, now).problem : undefined);
  const policy = policyState(facts, now);
  return view(policy.state, policy.problem);
}

export interface DnsGatewayView extends GatewayStatusView {
  id: string;
  status: DnsReportedStatus | null;
}

/** Every DNS gateway anything is known about, except those that were turned off or revoked. */
export function dnsGatewayViews(
  view: DnsStatusView,
  inventory: NetworkGateway[],
  reporters: DnsReporter[],
  now: number,
): DnsGatewayView[] {
  const reported = new Map(view.gateways.map((row) => [row.gateway_id, row.status]));
  const known = new Map(inventory.map((gateway) => [gateway.id, gateway]));
  const ids = new Set([
    ...reported.keys(),
    ...inventory.filter((gateway) => gateway.kind === "dns").map((gateway) => gateway.id),
    ...reporters.map((reporter) => reporter.gateway_id),
  ]);
  return [...ids].flatMap((id) => {
    const status = reported.get(id) ?? null;
    const result = gatewayStatus(
      {
        gateway: known.get(id),
        dns: { status, saved: view.desired_version },
        reporter: reporters.find((reporter) => reporter.gateway_id === id),
      },
      now,
    );
    return result.state === "off" || result.state === "revoked" ? [] : [{ ...result, id, status }];
  });
}

/** The household's DNS as a whole: one gateway in use is enough for the settings to work. */
export function overallState(gateways: { state: GatewayState }[]): GatewayState | "none" {
  const states = new Set(gateways.map((gateway) => gateway.state));
  const order: GatewayState[] = ["current", "failed", "updating", "detached", "silent"];
  return order.find((state) => states.has(state)) ?? "none";
}

export interface BlockingStatus {
  label: string;
  tone: string;
  /** Something to look at that does not stop blocking. */
  note?: string;
}

/**
 * Whether lookups are being blocked. A gateway that refused the newest settings still blocks with the
 * ones before, so only what it runs counts.
 */
export function blockingStatus(
  gateways: DnsGatewayView[],
  saved: number | null,
  /** Apps, websites or rules are blocked besides the lists. */
  otherRules = false,
): BlockingStatus {
  const overall = overallState(gateways);
  if (overall === "none") return { label: "No DNS gateway connected", tone: "text-warning" };
  if (overall === "silent")
    return { label: "The DNS gateway isn’t reporting", tone: "text-warning" };
  if (saved === null) return { label: "Not set up", tone: "text-warning" };
  const running = gateways.filter(
    (gateway) => gateway.state !== "silent" && gateway.status?.applied,
  );
  if (running.length === 0) return { label: "Starting", tone: "text-info" };
  const lists = running.flatMap((gateway) => gateway.status?.sources ?? []);
  if (!otherRules && !lists.some(listInUse))
    return { label: "Nothing is blocked yet", tone: "text-warning" };
  const failing = new Set(lists.filter((list) => listProblem(list)).map((list) => list.id)).size;
  return {
    label: "On",
    tone: "text-success",
    ...(failing
      ? { note: failing === 1 ? "1 list has a problem" : `${failing} lists have a problem` }
      : {}),
  };
}
