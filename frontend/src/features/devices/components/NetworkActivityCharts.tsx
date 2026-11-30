import { ServiceIcon } from "./ServiceIcon";
import { useState } from "react";
import {
  AppWindow,
  ArrowDown,
  ArrowUp,
  Camera,
  AudioLines,
  Bot,
  BriefcaseBusiness,
  CheckCircle2,
  Code2,
  FileText,
  Folder,
  Gamepad2,
  Globe,
  HelpCircle,
  LockKeyhole,
  Mail,
  MessageCircle,
  Music2,
  Network,
  Search,
  ShieldBan,
  ShoppingBag,
  Video,
} from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import type { RouterApplication } from "@/api/endpoints/routerObservations";
import {
  applicationCategory,
  applicationGroups,
  applicationBytes,
  dnsSeries,
  dnsDomainRows,
  type DnsObservation,
} from "../lib/networkActivityData";
function trafficColor(label: string): string {
  if (/encrypt/i.test(label)) return "#94a3b8";
  if (/unidentified|more categories/i.test(label)) return "#64748b";
  if (/social/i.test(label)) return "#a78bfa";
  if (/stream|video/i.test(label)) return "#fbbf24";
  if (/file/i.test(label)) return "#22d3ee";
  if (/generative|\bai\b/i.test(label)) return "#f472b6";
  if (/message|voip/i.test(label)) return "#2dd4bf";
  if (/email/i.test(label)) return "#fb7185";
  if (/business/i.test(label)) return "#fb923c";
  return "#60a5fa";
}
function bytes(n: number): string {
  if (n < 1000) return `${n} B`;
  let v = n / 1000,
    i = 0;
  const units = ["KB", "MB", "GB", "TB"];
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  return `${v.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[i]}`;
}
const time = (at: string | number) =>
  new Date(at).toLocaleTimeString(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
function categoryIcon(label: string) {
  if (/email/i.test(label)) return Mail;
  if (/social|messag|communication|voip/i.test(label)) return MessageCircle;
  if (/stream|video/i.test(label)) return Video;
  if (/music|audio/i.test(label)) return AudioLines;
  if (/game/i.test(label)) return Gamepad2;
  if (/shop|commerce/i.test(label)) return ShoppingBag;
  if (/encrypt/i.test(label)) return LockKeyhole;
  if (/network|protocol|utility|infrastructure/i.test(label)) return Network;
  if (/web|search/i.test(label)) return Globe;
  if (/generative|\bai\b/i.test(label)) return Bot;
  if (/file/i.test(label)) return Folder;
  if (/business/i.test(label)) return BriefcaseBusiness;
  return AppWindow;
}
function appIcon(app: RouterApplication) {
  const n = app.name ?? "";
  if (/youtube/i.test(n)) return Video;
  if (/instagram/i.test(n)) return Camera;
  if (/github/i.test(n)) return Code2;
  if (/spotify|music/i.test(n)) return Music2;
  if (/mail|outlook/i.test(n)) return Mail;
  if (/chatgpt|claude|grok/i.test(n)) return Bot;
  if (/whatsapp|messenger|slack|telegram/i.test(n)) return MessageCircle;
  if (/docs|office/i.test(n)) return FileText;
  if (/cursor|visual studio|docker/i.test(n)) return Code2;
  return categoryIcon(applicationCategory(app));
}
export function ApplicationUsage({ apps }: { apps: RouterApplication[] }) {
  const [selected, setSelected] = useState<string | null>(null),
    [showAll, setShowAll] = useState(false);
  const groups = applicationGroups(apps),
    total = groups.reduce((n, g) => n + g.bytes, 0);
  if (!groups.length)
    return (
      <p className="py-6 text-sm text-muted-foreground">
        No application traffic reported for this period.
      </p>
    );
  const slices =
    groups.length > 6
      ? [
          ...groups.slice(0, 5),
          {
            label: "More categories",
            rows: groups.slice(5).flatMap((g) => g.rows),
            bytes: groups.slice(5).reduce((n, g) => n + g.bytes, 0),
          },
        ]
      : groups;
  const visibleApps = (
    selected
      ? (groups.find((g) => g.label === selected)?.rows ?? [])
      : groups.flatMap((g) => g.rows)
  )
    .slice()
    .sort((a, b) => applicationBytes(b) - applicationBytes(a));
  const rows = showAll ? visibleApps : visibleApps.slice(0, 7);
  const max = Math.max(1, ...visibleApps.map(applicationBytes));
  return (
    <section
      id="applications"
      className="scroll-mt-6 space-y-5"
      aria-label="Application traffic breakdown"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h3 className="text-base font-semibold">Applications</h3>
        <p className="text-sm text-muted-foreground">Data transferred / last 24 hours</p>
      </div>
      <div className="grid gap-8 lg:grid-cols-[minmax(0,0.9fr)_minmax(0,1.1fr)]">
        <div className="space-y-5">
          <div className="flex flex-wrap items-center gap-6 rounded-xl bg-muted/20 p-5">
            <div className="relative mx-auto size-44 shrink-0">
              <svg
                viewBox="0 0 140 140"
                role="img"
                aria-label={`Application traffic by category, ${bytes(total)} total`}
                className="size-full -rotate-90"
              >
                <circle cx="70" cy="70" r="54" fill="none" stroke="var(--muted)" strokeWidth="16" />
                {slices.map((g, i) => {
                  const share = (g.bytes / total) * 100;
                  const start =
                    (slices.slice(0, i).reduce((n, slice) => n + slice.bytes, 0) / total) * 100;
                  return (
                    <circle
                      key={g.label}
                      cx="70"
                      cy="70"
                      r="54"
                      fill="none"
                      pathLength="100"
                      stroke={trafficColor(g.label)}
                      strokeWidth="16"
                      strokeDasharray={`${share} ${100 - share}`}
                      strokeDashoffset={-start}
                    >
                      <title>
                        {g.label}: {bytes(g.bytes)}, {Math.round(share)}%
                      </title>
                    </circle>
                  );
                })}
              </svg>
              <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center">
                <span className="text-xl font-semibold tabular-nums">{bytes(total)}</span>
                <span className="mt-1 text-xs text-muted-foreground">Total traffic</span>
              </div>
            </div>
            <div className="min-w-0 flex-1 space-y-2">
              {slices.map((g) => (
                <div key={g.label} className="flex items-center gap-2 text-sm">
                  <span
                    className="size-2.5 shrink-0 rounded-sm"
                    style={{ background: trafficColor(g.label) }}
                  />
                  <span className="min-w-0 flex-1">{g.label}</span>
                  <span className="tabular-nums text-muted-foreground">
                    {Math.round((g.bytes / total) * 100)}%
                  </span>
                </div>
              ))}
            </div>
          </div>
          <label className="flex flex-wrap items-center gap-3 text-sm">
            <span className="font-medium">Category</span>
            <select
              aria-label="Application category"
              value={selected ?? ""}
              onChange={(e) => {
                setSelected(e.target.value || null);
                setShowAll(false);
              }}
              className="h-10 min-w-0 flex-1 rounded-md border border-input bg-background px-3 text-sm focus-visible:outline-2 focus-visible:outline-ring"
            >
              <option value="">All applications</option>
              {groups.map((g) => (
                <option key={g.label} value={g.label}>
                  {g.label} ({g.rows.length})
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className="min-w-0">
          <div className="mb-2 flex items-center justify-between text-sm">
            <h4 className="font-medium">{selected ?? "Top applications"}</h4>
            <span className="text-xs text-muted-foreground">Traffic</span>
          </div>
          <div className="divide-y divide-border/60">
            {rows.map((a) => {
              const Icon = appIcon(a);
              const size = applicationBytes(a);
              return (
                <div key={`${a.category_id}:${a.application_id}`} className="flex gap-3 py-3">
                  <div className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted/50">
                    <ServiceIcon name={a.name ?? ""} fallback={Icon} />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-3 text-sm">
                      <span className="truncate font-medium" title={a.name ?? undefined}>
                        {a.name ?? `Unidentified app (${a.application_id})`}
                      </span>
                      <span className="shrink-0 tabular-nums">{bytes(size)}</span>
                    </div>
                    <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-muted">
                      <div
                        className="h-full rounded-full"
                        style={{
                          width: `${(size / max) * 100}%`,
                          background: trafficColor(applicationCategory(a)),
                        }}
                      />
                    </div>
                    <div className="mt-1.5 flex flex-wrap gap-3 text-xs tabular-nums">
                      <span className="inline-flex items-center gap-1 text-info" title="Downloaded">
                        <ArrowDown className="size-3.5" aria-label="Downloaded" />
                        {bytes(a.received_bytes)}
                      </span>
                      <span
                        className="inline-flex items-center gap-1 text-violet-400"
                        title="Uploaded"
                      >
                        <ArrowUp className="size-3.5" aria-label="Uploaded" />
                        {bytes(a.transmitted_bytes)}
                      </span>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
          {visibleApps.length > 7 ? (
            <Button variant="ghost" size="sm" className="mt-3" onClick={() => setShowAll(!showAll)}>
              {showAll ? "Show fewer" : `Show all ${visibleApps.length} applications`}
            </Button>
          ) : null}
        </div>
      </div>
    </section>
  );
}
function reasonLabel(reason: string) {
  if (/list|filter/i.test(reason)) return "Blocklist";
  if (/service/i.test(reason)) return "Blocked service";
  if (/profile|rule|deny/i.test(reason)) return "Device rule";
  return "Blocked";
}
export function DnsActivityHistory({
  events,
  truncated,
  address,
}: {
  events: DnsObservation[];
  truncated: boolean;
  address: string;
}) {
  const [filter, setFilter] = useState<"all" | "allowed" | "blocked" | "unknown">("all"),
    [search, setSearch] = useState("");
  const series = dnsSeries(events),
    rows = dnsDomainRows(events, filter, search);
  const counts = {
    all: events.length,
    allowed: events.filter((e) => e.allow === true).length,
    blocked: events.filter((e) => e.allow === false).length,
    unknown: events.filter((e) => e.allow === null).length,
  };
  const max = Math.max(1, ...series.map((b) => b.allowed + b.blocked + b.unknown)),
    width = 720,
    height = 152,
    barWidth = series.length ? (width - 36) / series.length : 1,
    plotBarWidth = Math.max(2, Math.min(42, barWidth - 8));
  return (
    <section id="dns-activity" className="scroll-mt-6 space-y-5" aria-label="DNS activity history">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h3 className="text-base font-semibold">DNS activity</h3>
        <p className="text-sm text-muted-foreground">
          {truncated
            ? `Latest ${events.length} recorded requests`
            : `${events.length} recorded requests`}
        </p>
      </div>
      {series.length ? (
        <div className="relative rounded-xl bg-muted/20 px-4 pb-3 pt-5">
          <span className="absolute left-3 top-4 text-xs tabular-nums text-muted-foreground">
            {max}
          </span>
          <span className="absolute bottom-9 left-3 text-xs text-muted-foreground">0</span>
          <svg
            viewBox={`0 0 ${width} ${height}`}
            className="block h-40 w-full"
            preserveAspectRatio="none"
            role="img"
            aria-label="Recorded DNS requests over time: allowed, blocked and unknown"
          >
            <title>
              Recent recorded DNS requests. {counts.allowed} allowed, {counts.blocked} blocked,{" "}
              {counts.unknown} unknown.
            </title>
            {[0, 0.5, 1].map((_, i) => {
              const y = height - 16 - (i / 2) * (height - 28);
              return (
                <g key={i}>
                  <line x1="30" x2={width} y1={y} y2={y} stroke="var(--border)" strokeWidth="1" />
                </g>
              );
            })}
            {series.map((b, i) => {
              const scale = (height - 28) / max;
              const a = b.allowed * scale,
                d = b.blocked * scale,
                u = b.unknown * scale,
                base = height - 16,
                x = 34 + i * barWidth + (barWidth - plotBarWidth) / 2;
              return (
                <g key={b.at}>
                  <title>
                    {time(b.at)}–{time(b.end)}: {b.allowed} allowed, {b.blocked} blocked,{" "}
                    {b.unknown} unknown
                  </title>
                  <rect x={x} y={base - a} width={plotBarWidth} height={a} rx="2" fill="#60a5fa" />
                  <rect
                    x={x}
                    y={base - a - d}
                    width={plotBarWidth}
                    height={d}
                    rx="2"
                    fill="var(--destructive)"
                  />
                  <rect
                    x={x}
                    y={base - a - d - u}
                    width={plotBarWidth}
                    height={u}
                    rx="2"
                    fill="var(--muted-foreground)"
                  />
                </g>
              );
            })}
          </svg>
          <div className="ml-7 flex justify-between text-xs tabular-nums text-muted-foreground">
            <span>{time(series[0].at)}</span>
            <span>{time(series[series.length - 1].end)}</span>
          </div>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap gap-1" role="group" aria-label="Filter DNS results">
          {(["all", "allowed", "blocked", "unknown"] as const)
            .filter((k) => k !== "unknown" || counts.unknown > 0)
            .map((k) => (
              <Button
                key={k}
                size="sm"
                variant={filter === k ? "secondary" : "ghost"}
                aria-pressed={filter === k}
                onClick={() => setFilter(k)}
              >
                <span
                  className={`size-2 rounded-full ${k === "allowed" ? "bg-info" : k === "blocked" ? "bg-destructive" : k === "unknown" ? "bg-muted-foreground" : "bg-foreground/70"}`}
                  aria-hidden="true"
                />
                {k === "all" ? "All" : k[0].toUpperCase() + k.slice(1)}{" "}
                <span className="tabular-nums text-muted-foreground">{counts[k]}</span>
              </Button>
            ))}
        </div>
        <label className="flex h-9 items-center gap-2 rounded-md border border-input px-3">
          <Search className="size-3.5 text-muted-foreground" aria-hidden="true" />
          <input
            className="min-w-0 w-40 bg-transparent text-sm outline-none"
            aria-label="Search DNS domains"
            placeholder="Search domains"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        </label>
      </div>
      {rows.length ? (
        <table className="w-full table-fixed text-left text-sm">
          <thead className="border-b border-border text-xs text-muted-foreground">
            <tr>
              <th scope="col" className="pb-3 pr-3 font-medium">
                Domain
              </th>
              <th scope="col" className="w-24 pb-3 font-medium">
                Result
              </th>
              <th scope="col" className="w-14 pb-3 text-right font-medium">
                Count
              </th>
              <th scope="col" className="hidden w-24 pb-3 text-right font-medium sm:table-cell">
                Last seen
              </th>
            </tr>
          </thead>
          <tbody className="divide-y divide-border/60">
            {rows.map((row) => {
              const Icon =
                row.allow === true ? CheckCircle2 : row.allow === false ? ShieldBan : HelpCircle;
              return (
                <tr
                  key={JSON.stringify([row.domain, row.allow, row.reason])}
                  className="align-top hover:bg-muted/20"
                >
                  <td className="py-3 pr-4">
                    <div className="flex items-start gap-2.5">
                      <ServiceIcon
                        name={row.domain ?? ""}
                        domain
                        fallback={Globe}
                        className="mt-0.5 size-4 shrink-0"
                      />
                      <span className="block min-w-0 break-words font-medium [overflow-wrap:anywhere]">
                        {row.domain ?? "Question not recorded"}
                      </span>
                    </div>
                    {row.allow === false ? (
                      <span className="mt-1 block text-xs text-muted-foreground">
                        {reasonLabel(row.reason)}
                      </span>
                    ) : null}
                  </td>
                  <td className="py-3">
                    <span
                      className={`inline-flex items-center gap-1.5 text-xs font-medium ${row.allow === true ? "text-info" : row.allow === false ? "text-destructive" : "text-muted-foreground"}`}
                    >
                      <Icon className="size-3.5 shrink-0" aria-hidden="true" />
                      {row.allow === true ? "Allowed" : row.allow === false ? "Blocked" : "Unknown"}
                    </span>
                  </td>
                  <td className="py-3 text-right tabular-nums">{row.count}</td>
                  <td className="hidden py-3 text-right text-xs tabular-nums text-muted-foreground sm:table-cell">
                    {time(row.lastAt)}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      ) : (
        <p className="py-6 text-sm text-muted-foreground">
          {search
            ? "No matching domains in these requests."
            : filter === "blocked"
              ? "No blocked requests in this sample."
              : "No requests recorded in this view."}
        </p>
      )}
      <p className="text-xs text-muted-foreground">
        Requests from {address}. Addresses can be shared or reassigned.
      </p>
    </section>
  );
}
