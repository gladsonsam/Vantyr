import {
  Bell,
  CalendarClock,
  Database,
  Globe,
  Info,
  MonitorDown,
  Plus,
  Router,
  ScrollText,
  Server,
  ServerCog,
  ShieldBan,
  ShieldCheck,
  Signpost,
  WifiOff,
  type LucideIcon,
} from "lucide-react";
import type { DeviceRow } from "@/features/devices/lib/deviceModel";
import { connectedCount } from "@/features/devices/lib/deviceModel";
import { devicePresentation } from "@/features/devices/lib/deviceIcons";

/** A page or action the palette can go to. */
export interface CommandTarget {
  label: string;
  /** Other words people type for it. */
  keywords?: string[];
  icon: LucideIcon;
  to: string;
  /** Left out until something is typed, so the first list stays short. */
  searchOnly?: boolean;
}

export interface CommandDevice {
  key: string;
  label: string;
  online: boolean;
  keywords: string[];
}

/** Pages one level below the menu, and what else people call them. */
export function deepPages({
  isAdmin,
  showNetwork,
}: {
  isAdmin: boolean;
  showNetwork: boolean;
}): CommandTarget[] {
  const network: CommandTarget[] = [
    {
      label: "Query log",
      keywords: ["dns", "lookups", "requests", "history", "log"],
      icon: ScrollText,
      to: "/network/dns",
    },
    {
      label: "Gateways",
      keywords: ["dns server", "appliance", "status", "health"],
      icon: Server,
      to: "/network/gateways",
      searchOnly: true,
    },
  ];
  const networkAdmin: CommandTarget[] = [
    {
      label: "Redirects",
      keywords: ["dns", "records", "rewrites", "local names", "hostnames", "custom"],
      icon: Signpost,
      to: "/network/dns/redirects",
    },
    {
      label: "Blocking",
      keywords: ["dns", "ads", "adblock", "trackers", "block lists", "filters", "websites"],
      icon: ShieldBan,
      to: "/network/dns/blocking",
    },
    {
      label: "Router",
      keywords: ["unifi", "wifi", "clients", "ports", "networks", "firewall"],
      icon: Router,
      to: "/network/router",
    },
    {
      label: "DNS settings",
      keywords: ["upstream", "resolver", "servers", "privacy", "cache"],
      icon: Globe,
      to: "/network/dns/settings",
      searchOnly: true,
    },
    {
      label: "Web protection",
      keywords: ["proxy", "https", "inspection", "certificate"],
      icon: ShieldCheck,
      to: "/network/proxy",
      searchOnly: true,
    },
  ];
  const admin: CommandTarget[] = [
    {
      label: "Alerts",
      keywords: ["rules", "notify", "warnings", "keywords"],
      icon: Bell,
      to: "/rules?tab=alert-rules",
    },
    {
      label: "App blocking",
      keywords: ["rules", "programs", "games"],
      icon: ShieldBan,
      to: "/rules?tab=app-blocking",
      searchOnly: true,
    },
    {
      label: "Internet rules",
      keywords: ["block", "schedule", "bedtime", "offline"],
      icon: WifiOff,
      to: "/rules?tab=internet-access",
      searchOnly: true,
    },
    {
      label: "Scheduled scripts",
      keywords: ["rules", "automation", "commands"],
      icon: CalendarClock,
      to: "/rules?tab=scheduled-scripts",
      searchOnly: true,
    },
    {
      label: "Agent settings",
      keywords: ["enroll", "enrollment", "install", "tokens", "add device"],
      icon: MonitorDown,
      to: "/settings?section=agents",
      searchOnly: true,
    },
  ];
  const settings: CommandTarget[] = [
    {
      label: "Data settings",
      keywords: ["retention", "recall", "storage", "categories", "delete history"],
      icon: Database,
      to: "/settings?section=data",
      searchOnly: true,
    },
    {
      label: "Notification settings",
      keywords: ["alerts", "push", "email", "telegram"],
      icon: Bell,
      to: "/settings?section=alerts",
      searchOnly: true,
    },
    {
      label: "System settings",
      keywords: ["about", "version", "update", "server"],
      icon: isAdmin ? ServerCog : Info,
      to: "/settings?section=system",
      searchOnly: true,
    },
  ];
  return [
    ...(showNetwork ? network : []),
    ...(showNetwork && isAdmin ? networkAdmin : []),
    ...(isAdmin ? admin : []),
    ...settings,
  ];
}

export const ADD_REDIRECT: CommandTarget = {
  label: "Add redirect",
  keywords: ["new", "create", "dns", "record", "local name"],
  icon: Plus,
  to: "/network/dns/redirects?add=1",
};

/** Every device, online ones first. */
export function commandDevices(rows: DeviceRow[]): CommandDevice[] {
  return rows
    .map((row) => ({
      key: row.key,
      label: row.label,
      online: connectedCount(row) > 0,
      keywords: [
        row.networkLabel,
        row.router?.address,
        ...(row.agentNetwork ?? []).map((binding) => binding.address),
        ...(row.members ?? []).flatMap((member) => [member.label, member.address]),
        ...row.people.map(({ person }) => person.display_name),
        devicePresentation(row.type, row.label).label,
      ].filter((word): word is string => Boolean(word)),
    }))
    .sort((a, b) => Number(b.online) - Number(a.online) || a.label.localeCompare(b.label));
}

/**
 * How well a search fits a name and its other words, 0 for not at all. Every typed word has to be
 * found, and the start of a word in the name counts most.
 */
export function matchScore(search: string, label: string, keywords: string[] = []): number {
  const name = label.toLowerCase();
  const others = keywords.join(" ").toLowerCase();
  const startsWord = (text: string, word: string) =>
    text.split(/[^\p{L}\p{N}.:]+/u).some((part) => part.startsWith(word));
  let score = 1;
  for (const word of search.toLowerCase().split(/\s+/).filter(Boolean)) {
    score = Math.min(
      score,
      name.startsWith(word)
        ? 1
        : startsWord(name, word)
          ? 0.9
          : name.includes(word)
            ? 0.7
            : startsWord(others, word)
              ? 0.5
              : others.includes(word)
                ? 0.3
                : 0,
    );
  }
  return score;
}
