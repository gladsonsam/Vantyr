import {
  AppWindow,
  AudioLines,
  Bot,
  BriefcaseBusiness,
  Camera,
  Code2,
  FileText,
  Folder,
  Gamepad2,
  Globe,
  LockKeyhole,
  Mail,
  MessageCircle,
  Music2,
  Network,
  ShoppingBag,
  Video,
} from "lucide-react";
import type { RouterApplication } from "@/api/endpoints/routerObservations";
export interface DnsObservation {
  domain: string | null;
  allow: boolean | null;
  reason: string;
  observed_at: string;
}
export function applicationCategory(app: RouterApplication): string {
  const raw = app.category_name;
  if (raw && !/^(unknown|unclassified)$/i.test(raw))
    return raw
      .replace(/Media Streaming Services/i, "Streaming")
      .replace(/Social Networks/i, "Social");
  return /^(ssl\/tls|quic|https|http protocol over tls ssl)$/i.test(app.name ?? "")
    ? "Encrypted traffic"
    : "Unidentified traffic";
}
export const applicationBytes = (app: RouterApplication) =>
  app.received_bytes + app.transmitted_bytes;
export function applicationGroups(apps: RouterApplication[]) {
  const groups = new Map<string, RouterApplication[]>();
  for (const app of apps)
    if (applicationBytes(app) > 0) {
      const key = applicationCategory(app);
      groups.set(key, [...(groups.get(key) ?? []), app]);
    }
  return [...groups]
    .map(([label, rows]) => ({
      label,
      rows: rows.sort((a, b) => applicationBytes(b) - applicationBytes(a)),
      bytes: rows.reduce((n, a) => n + applicationBytes(a), 0),
    }))
    .sort((a, b) => b.bytes - a.bytes);
}
export function dnsSeries(events: DnsObservation[]) {
  const valid = events.filter((e) => Number.isFinite(Date.parse(e.observed_at)));
  if (!valid.length) return [];
  const times = valid.map((e) => Date.parse(e.observed_at));
  const min = Math.min(...times),
    max = Math.max(...times);
  const width = Math.max(1000, Math.ceil((max - min + 1) / 12 / 1000) * 1000),
    start = Math.floor(min / width) * width;
  const series = Array.from({ length: Math.floor((max - start) / width) + 1 }, (_, i) => ({
    at: start + i * width,
    end: start + (i + 1) * width,
    allowed: 0,
    blocked: 0,
    unknown: 0,
  }));
  for (const e of valid) {
    const b = series[Math.floor((Date.parse(e.observed_at) - start) / width)];
    if (e.allow === true) b.allowed++;
    else if (e.allow === false) b.blocked++;
    else b.unknown++;
  }
  return series;
}
export function dnsDomainRows(
  events: DnsObservation[],
  filter: "all" | "allowed" | "blocked" | "unknown",
  search: string,
) {
  const rows = new Map<
    string,
    { domain: string | null; allow: boolean | null; reason: string; count: number; lastAt: string }
  >();
  for (const e of events) {
    if (
      filter !== "all" &&
      (filter === "allowed"
        ? e.allow !== true
        : filter === "blocked"
          ? e.allow !== false
          : e.allow !== null)
    )
      continue;
    if (search && !(e.domain ?? "").toLowerCase().includes(search.trim().toLowerCase())) continue;
    const key = JSON.stringify([e.domain, e.allow, e.reason]);
    const row = rows.get(key);
    if (row) {
      row.count++;
      if (Date.parse(e.observed_at) > Date.parse(row.lastAt)) row.lastAt = e.observed_at;
    } else
      rows.set(key, {
        domain: e.domain,
        allow: e.allow,
        reason: e.reason,
        count: 1,
        lastAt: e.observed_at,
      });
  }
  return [...rows.values()].sort((a, b) => Date.parse(b.lastAt) - Date.parse(a.lastAt));
}

export function formatTraffic(n: number): string {
  if (n < 1000) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = n / 1000;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  return `${value.toLocaleString(undefined, { maximumFractionDigits: value >= 100 ? 0 : 1 })} ${units[unit]}`;
}

export function categoryColor(label: string): string {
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

/** A stand-in for apps without a brand icon of their own. */
export function applicationIcon(app: RouterApplication) {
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

export function blockedReason(reason: string) {
  if (/list|filter/i.test(reason)) return "Blocklist";
  if (/service/i.test(reason)) return "Blocked service";
  if (/profile|rule|deny/i.test(reason)) return "Device rule";
  return "Blocked";
}
