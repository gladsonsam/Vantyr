import {
  Activity,
  Monitor,
  Cpu,
  FolderOpen,
  Keyboard,
  LayoutGrid,
  Globe,
  Package,
  FileCode,
  FileText,
  Settings,
  ShieldBan,
  Terminal,
  Zap,
  BarChart3,
  History,
  type LucideIcon,
} from "lucide-react";

export const TAB_KEYS = [
  "live",
  "activity",
  "recall",
  "specs",
  "software",
  "scripts",
  "logs",
  "analytics",
  "keys",
  "windows",
  "urls",
  "alerts",
  "files",
  "control",
  "terminal",
  "settings",
] as const;

export type TabKey = (typeof TAB_KEYS)[number];

export function isTabKey(value: string | null): value is TabKey {
  return (TAB_KEYS as readonly (string | null)[]).includes(value);
}

type AgentTabIcon = LucideIcon;

/** Six views of the same history. They share one sidebar entry (Activity) and one row of tabs. */
export const ACTIVITY_VIEWS: TabKey[] = [
  "activity",
  "urls",
  "windows",
  "keys",
  "alerts",
  "analytics",
];

export interface AgentNavGroup {
  /** No heading for the first group: what you look at most needs no title. */
  label: string | null;
  tabs: TabKey[];
}

/**
 * The device's sidebar: every tool in plain sight, one click away. `activity` stands for all of
 * `ACTIVITY_VIEWS`. The URL stays `?tab=<TabKey>`, so every tool keeps its address.
 */
export const AGENT_NAV_GROUPS: AgentNavGroup[] = [
  { label: null, tabs: ["live", "activity", "recall"] },
  { label: "Control", tabs: ["control", "files", "terminal", "scripts", "software"] },
  { label: "System", tabs: ["specs", "logs", "settings"] },
];

/** The sidebar entry that is open for a tool. */
export function agentNavTab(tab: TabKey): TabKey {
  return ACTIVITY_VIEWS.includes(tab) ? "activity" : tab;
}

/** The sidebar's name for an entry; the other names come from `AGENT_TAB_META`. */
export function agentNavLabel(tab: TabKey): string {
  return tab === "activity" ? "Activity" : AGENT_TAB_META[tab].label;
}

/** Every tool, in sidebar order. */
const TAB_ORDER: TabKey[] = AGENT_NAV_GROUPS.flatMap((group) =>
  group.tabs.flatMap((tab) => (tab === "activity" ? ACTIVITY_VIEWS : [tab])),
);

function groupLabel(tab: TabKey): string {
  if (ACTIVITY_VIEWS.includes(tab)) return "activity";
  return (AGENT_NAV_GROUPS.find((group) => group.tabs.includes(tab))?.label ?? "").toLowerCase();
}

/** Agent page tab from the `?tab=` query value. */
export function agentTabFromParam(tab: string | null): TabKey {
  return isTabKey(tab) ? tab : "activity";
}

interface AgentTabDefinition {
  /** Short and concrete: what the person will see, not how the system is organised. */
  label: string;
  /** One line shown beside the tool in the ⌘K palette. */
  hint: string;
  /** Extra words the palette search matches (synonyms). */
  keywords: string[];
  icon: AgentTabIcon;
}

export const AGENT_TAB_META: Record<TabKey, AgentTabDefinition> = {
  live: {
    label: "Screen",
    hint: "Watch and control the screen",
    keywords: ["live", "remote", "view", "control", "desktop"],
    icon: Monitor,
  },
  activity: {
    label: "Timeline",
    hint: "What happened, hour by hour",
    keywords: ["history", "sessions", "events", "feed"],
    icon: Activity,
  },
  recall: {
    label: "Recall",
    hint: "Replay what was on screen",
    keywords: ["screenshots", "recordings", "frames", "playback", "history"],
    icon: History,
  },
  analytics: {
    label: "Usage",
    hint: "Browsing time and top sites",
    keywords: ["analytics", "charts", "categories", "stats", "reports"],
    icon: BarChart3,
  },
  urls: {
    label: "Websites",
    hint: "Pages visited, with categories",
    keywords: ["urls", "browsing", "history", "links", "sites", "chrome"],
    icon: Globe,
  },
  keys: {
    label: "Keystrokes",
    hint: "What was typed, by app",
    keywords: ["keys", "typing", "keyboard", "keylogger", "text"],
    icon: Keyboard,
  },
  windows: {
    label: "Apps",
    hint: "Which apps and windows were in use",
    keywords: ["windows", "programs", "focus", "titles"],
    icon: LayoutGrid,
  },
  alerts: {
    label: "Alerts",
    hint: "Alerts raised by rules",
    keywords: ["rule", "events", "triggers", "notifications"],
    icon: Zap,
  },
  specs: {
    label: "Specs",
    hint: "Hardware, drives and network",
    keywords: ["hardware", "cpu", "memory", "ram", "disk", "drives", "network", "os", "system"],
    icon: Cpu,
  },
  software: {
    label: "Software",
    hint: "Installed apps",
    keywords: ["programs", "installed", "uninstall", "updates", "apps"],
    icon: Package,
  },
  files: {
    label: "Files",
    hint: "Browse and transfer files",
    keywords: ["folders", "download", "upload", "explorer", "browse"],
    icon: FolderOpen,
  },
  scripts: {
    label: "Scripts",
    hint: "Run commands on the device",
    keywords: ["scripts", "powershell", "bash", "command", "automation", "run"],
    icon: FileCode,
  },
  control: {
    label: "Blocking",
    hint: "Block apps and network access",
    keywords: ["control", "block", "firewall", "internet", "overview", "restrict"],
    icon: ShieldBan,
  },
  terminal: {
    label: "Terminal",
    hint: "Open a shell on the device",
    keywords: ["shell", "console", "cmd", "powershell", "ssh"],
    icon: Terminal,
  },
  logs: {
    label: "Logs",
    hint: "Log output from the agent",
    keywords: ["logs", "debug", "diagnostics", "troubleshoot", "errors"],
    icon: FileText,
  },
  settings: {
    label: "Settings",
    hint: "Modules, groups, updates and removal",
    keywords: [
      "modules",
      "permissions",
      "groups",
      "retention",
      "delete",
      "remove",
      "update",
      "icon",
    ],
    icon: Settings,
  },
};

function wordStarts(text: string, token: string): boolean {
  return text.split(/[^a-z0-9]+/).some((word) => word.startsWith(token));
}

/** How well one search word fits a tool: lower is better, null is no match. Whole words only; no fuzzy matching. */
function tokenScore(tab: TabKey, token: string): number | null {
  const meta = AGENT_TAB_META[tab];
  const label = meta.label.toLowerCase();
  if (label.startsWith(token)) return 0;
  if (wordStarts(label, token)) return 1;
  if (label.includes(token)) return 2;
  const group = groupLabel(tab);
  const loose = `${meta.keywords.join(" ")} ${meta.hint}`.toLowerCase();
  if (wordStarts(loose, token)) return 3;
  if (wordStarts(group, token)) return 4;
  if (loose.includes(token)) return 5;
  return null;
}

/** Tools matching every word of `query`, best match first (catalog order breaks ties). Empty query → no filtering. */
export function searchAgentTabs(query: string): TabKey[] {
  const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return TAB_ORDER;
  const ranked: { tab: TabKey; score: number; order: number }[] = [];
  TAB_ORDER.forEach((tab, order) => {
    let score = 0;
    for (const token of tokens) {
      const s = tokenScore(tab, token);
      if (s === null) return;
      score += s;
    }
    ranked.push({ tab, score, order });
  });
  return ranked.sort((a, b) => a.score - b.score || a.order - b.order).map((r) => r.tab);
}
