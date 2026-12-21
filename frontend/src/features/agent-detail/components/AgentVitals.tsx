import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Check, Copy } from "lucide-react";
import type { Agent, AgentInfo, AgentLiveStatus, AgentMetricsResponse } from "@/api/types";
import { agentQueries } from "@/api/queries/agents";
import { ruleQueries } from "@/api/queries/rules";
import { primaryIp } from "@/features/fleet/lib/agentNetwork";
import { MetricRing } from "@/components/common/MetricRing";
import { cn } from "@/lib/utils";
import {
  agentVersion,
  formatLastSeen,
  formatUptime,
} from "@/features/agent-detail/lib/agentStatus";
import type { TabKey } from "@/features/agent-detail/lib/agentTabNav";

interface AgentVitalsProps {
  agent: Agent;
  info: AgentInfo | null;
  liveStatus?: AgentLiveStatus;
  /** The device's page (`/devices/:key`). When given, each fact links to the tool that explains it. */
  base?: string;
  updateAvailable?: boolean;
  /** From `lg` up, list the facts one per row (a narrow column beside the live screen). */
  stacked?: boolean;
  className?: string;
}

interface Vital {
  label: string;
  value: string;
  tone: string;
  mono?: boolean;
  /** Shown only from `sm` up (keeps the phone rows short). */
  extra?: string;
  /** 0–100: draws a ring gauge beside the value. */
  pct?: number;
  ring?: "cpu" | "memory";
  /** Status fact: shown first, with a coloured dot. */
  dot?: boolean;
  /** The tool that shows more about this fact. */
  tab?: TabKey;
  /** Copies the value instead of linking. */
  copy?: boolean;
}

function latestCpuPct(res: AgentMetricsResponse): number | null {
  const pts = res.points ?? [];
  const latest = pts.length ? pts[pts.length - 1] : null;
  return latest ? Math.round(latest.cpu_pct) : null;
}

function memoryParts(info: AgentInfo | null) {
  const total = info?.memory_total_mb;
  const used = info?.memory_used_mb;
  if (!total) return { pct: undefined, text: "—" };
  const pct = used ? Math.min(100, Math.round((used / total) * 100)) : 0;
  const usedGb = used ? Math.round(used / 1024) : 0;
  const totalGb = Math.round(total / 1024);
  return { pct, text: `${usedGb} / ${totalGb} GB` };
}

function vitalList(
  {
    agent,
    info,
    liveStatus,
    uptimeText,
    lastSeenText,
    version,
    updateAvailable,
  }: Pick<AgentVitalsProps, "agent" | "info" | "liveStatus" | "updateAvailable"> & {
    uptimeText: string;
    lastSeenText: string;
    version: string;
  },
  cpuPct: number | null,
  internetBlocked: boolean | null,
): Vital[] {
  const online = agent.online;
  const mem = memoryParts(info);
  const activity = liveStatus?.activity;
  const cores = info?.cpu_cores ? `${info.cpu_cores} cores` : undefined;

  return [
    ...(online
      ? [
          {
            label: "CPU",
            value: cpuPct != null ? `${cpuPct}%` : "—",
            extra: cores,
            tone: "text-foreground",
            pct: cpuPct ?? undefined,
            ring: "cpu" as const,
            tab: "specs" as const,
          },
          {
            label: "Session",
            value: activity === "afk" ? "Away" : "Active",
            tone: activity === "afk" ? "text-warning" : "text-success",
            dot: true,
            tab: "activity" as const,
          },
        ]
      : []),
    {
      label: "Memory",
      value: mem.text,
      tone: "text-foreground",
      pct: mem.pct,
      ring: "memory" as const,
      tab: "specs" as const,
    },
    {
      label: online ? "Uptime" : "Last seen",
      value: online ? uptimeText : lastSeenText,
      tone: "text-foreground",
      tab: "activity" as const,
    },
    {
      label: "IP",
      value: primaryIp(info) ?? "—",
      tone: "text-foreground",
      mono: true,
      copy: primaryIp(info) != null,
    },
    {
      label: "Version",
      value: `v${version}`,
      tone: updateAvailable ? "text-warning" : "text-foreground",
      tab: "settings" as const,
    },
    {
      label: "Internet",
      value: internetBlocked == null ? "—" : internetBlocked ? "Blocked" : "Allowed",
      tone: internetBlocked
        ? "text-destructive"
        : internetBlocked === false
          ? "text-success"
          : "text-muted-foreground",
      dot: true,
      tab: "control" as const,
    },
  ];
}

function useNowEvery(ms: number) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(timer);
  }, [ms]);
  return now;
}

/** Uptime as of now: the reported figure plus the time since the report. */
function liveUptimeSecs(info: AgentInfo | null, online: boolean, nowMs: number) {
  if (info?.uptime_secs == null) return undefined;
  if (!online || typeof info.ts !== "number" || !Number.isFinite(info.ts)) return info.uptime_secs;
  return info.uptime_secs + Math.max(0, Math.floor((nowMs - info.ts * 1000) / 1000));
}

const VITAL_CELL =
  "flex min-w-0 items-center gap-2.5 px-4 py-2.5 not-first:border-l not-first:border-border/60 max-sm:not-first:border-l-0";
/** Stacked: full-width rows divided by a rule on top instead of a rule on the left. */
const STACKED_CELL = "lg:w-full lg:not-first:border-t lg:not-first:border-l-0";

function VitalFace({ vital }: { vital: Vital }) {
  return (
    <>
      {vital.pct != null && vital.ring ? (
        <MetricRing percent={vital.pct} variant={vital.ring} size={26} stroke={3.5} />
      ) : vital.dot ? (
        <span
          className={cn("size-2 shrink-0 rounded-full bg-current", vital.tone)}
          aria-hidden="true"
        />
      ) : null}
      <div className="min-w-0 text-left">
        <span className="block text-xs text-muted-foreground">{vital.label}</span>
        <span
          className={cn(
            "m-0 block min-w-0 truncate text-sm font-medium tabular-nums",
            vital.tone,
            vital.mono && "font-mono",
          )}
          title={vital.extra ? `${vital.value} / ${vital.extra}` : vital.value}
        >
          {vital.value}
          {vital.extra && (
            <span className="hidden font-normal text-muted-foreground sm:inline">
              {" "}
              / {vital.extra}
            </span>
          )}
        </span>
      </div>
    </>
  );
}

function CopyVital({ vital, cellClass }: { vital: Vital; cellClass: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      title={copied ? "Copied" : `Copy ${vital.label}`}
      aria-label={`Copy ${vital.label} ${vital.value}`}
      onClick={() => {
        void navigator.clipboard?.writeText(vital.value).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1500);
        });
      }}
      className={cn(
        cellClass,
        "group/copy rounded-none outline-none hover:bg-muted/40 focus-visible:bg-muted/40",
      )}
    >
      <VitalFace vital={vital} />
      {copied ? (
        <Check className="size-3.5 shrink-0 text-success" aria-hidden="true" />
      ) : (
        <Copy
          className="size-3.5 shrink-0 text-muted-foreground opacity-0 transition-opacity group-hover/copy:opacity-100 group-focus-visible/copy:opacity-100"
          aria-hidden="true"
        />
      )}
    </button>
  );
}

/**
 * A compact row of device facts. With `base`, each fact opens the tool that explains it (CPU and
 * memory → Specs, session and uptime → Activity, internet → Blocking, version → Settings) and the
 * address copies on click. Facts live in a flowing grid so the strip wraps on narrow screens.
 */
export function AgentVitals({
  agent,
  info,
  liveStatus,
  base,
  updateAvailable = false,
  stacked = false,
  className,
}: AgentVitalsProps) {
  const online = agent.online;
  const nowMs = useNowEvery(30_000);
  const internetQuery = useQuery({
    ...ruleQueries.internetBlocked(agent.id),
    select: (res) => Boolean(res.blocked),
  });
  const internetBlocked = internetQuery.data ?? null;

  // Live CPU load isn't part of the system-info snapshot — pull the most recent
  // sample from the metrics time-series (same source the resource history chart uses).
  const cpuQuery = useQuery({
    ...agentQueries.metrics(agent.id, 1),
    enabled: online,
    select: latestCpuPct,
  });
  const cpuPct = online ? (cpuQuery.data ?? null) : null;

  const vitals = vitalList(
    {
      agent,
      info,
      liveStatus,
      uptimeText: formatUptime(liveUptimeSecs(info, online, nowMs)),
      lastSeenText: formatLastSeen(agent.last_seen),
      version: agentVersion(info, agent),
      updateAvailable,
    },
    cpuPct,
    internetBlocked,
  );

  const cell = cn(VITAL_CELL, stacked && STACKED_CELL);
  const renderVital = (vital: Vital) => {
    if (base && vital.copy) return <CopyVital key={vital.label} vital={vital} cellClass={cell} />;
    if (base && vital.tab)
      return (
        <Link
          key={vital.label}
          to={`${base}/agent?tab=${vital.tab}`}
          className={cn(cell, "outline-none hover:bg-muted/40 focus-visible:bg-muted/40")}
          aria-label={`${vital.label} ${vital.value}: open ${vital.tab === "control" ? "Blocking" : vital.tab}`}
        >
          <VitalFace vital={vital} />
        </Link>
      );
    return (
      <div key={vital.label} className={cell}>
        <VitalFace vital={vital} />
      </div>
    );
  };

  return (
    <div
      role="group"
      aria-label="Device summary"
      className={cn(
        "m-0 flex flex-wrap items-stretch overflow-hidden rounded-xl border border-border/80 bg-card/55",
        stacked && "lg:flex-col lg:flex-nowrap",
        className,
      )}
    >
      {vitals.map(renderVital)}
    </div>
  );
}
