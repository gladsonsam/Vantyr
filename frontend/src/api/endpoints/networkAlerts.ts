import { csrfHeaders, get, postJsonRes, putJson, requestJson } from "../client";
import type { BrowserSubscription } from "@/lib/browserPush";

export type AlertCondition =
  | { kind: "domain"; host: string; mode: "exact" | "suffix" }
  | {
      kind: "keyword";
      target: "host" | "observable_path";
      pattern: string;
      match_mode: "substring";
      case_insensitive: boolean;
    }
  | { kind: "path"; host: string; path: string; mode: "exact" | "segment_prefix" }
  | { kind: "url"; origin: string; path: string; mode: "exact" | "segment_prefix" }
  | { kind: "blocked_category"; category_key: string };
export interface NetworkAlertSettings {
  family: "network";
  name: string;
  enabled: boolean;
  scope: { kind: "household" } | { kind: "device"; device_id: string };
  condition: AlertCondition;
  cooldown_secs: number;
  recipient_binding_ids: string[];
}
export interface NetworkAlertRule {
  id: string;
  revision: number;
  settings: NetworkAlertSettings;
}
export interface NetworkAlertMatch {
  id: string;
  rule_name: string;
  observed_at: string;
  matched_at: string;
  observation: { kind: "dns" | "http"; host: string };
  decision: "allowed" | "blocked" | "unknown";
  delivery?: {
    pending: number;
    retryable: number;
    terminal: number;
    browsers_pending: number;
    browsers_accepted: number;
    browsers_failed: number;
    browsers_cancelled: number;
  };
  category:
    { state: "unknown" } | { state: "known"; provenance: { key: string; classifier_id: string } };
}
export interface AlertCategory {
  key: string;
  label: string;
  enabled: boolean;
}
export type AlertHistoryRow =
  | { state: "available"; history: NetworkAlertMatch }
  | { state: "unreadable"; id: string; reason: string };
export type AlertCursor = [string, string];
const base = (home: string) => `/network/households/${encodeURIComponent(home)}`;
export const networkAlerts = {
  capabilities: (home: string) =>
    get<{ external_delivery_enabled: boolean; public_key: string | null }>(
      `${base(home)}/alert-capabilities`,
    ),
  self: (home: string) => get<{ binding_id: string | null }>(`${base(home)}/alert-self`),
  register: (home: string, body: BrowserSubscription) =>
    postJsonRes<{ binding_id: string }>(`${base(home)}/alert-browser`, body),
  edit: (home: string, rule: NetworkAlertRule, settings: NetworkAlertSettings) =>
    putJson<NetworkAlertRule>(`${base(home)}/alert-rules/${encodeURIComponent(rule.id)}`, {
      expected_revision: rule.revision,
      rule: settings,
    }),
  categories: (home: string) =>
    get<{ classifier_enabled: boolean; categories: AlertCategory[] }>(
      `${base(home)}/alert-categories`,
    ),
  rules: (home: string) =>
    get<{ rules: NetworkAlertRule[]; limit: number }>(`${base(home)}/alert-rules`),
  create: (home: string, settings: NetworkAlertSettings) =>
    postJsonRes<NetworkAlertRule>(`${base(home)}/alert-rules`, settings),
  update: (home: string, rule: NetworkAlertRule, enabled: boolean) =>
    putJson<NetworkAlertRule>(`${base(home)}/alert-rules/${encodeURIComponent(rule.id)}`, {
      expected_revision: rule.revision,
      rule: { ...rule.settings, enabled },
    }),
  remove: (home: string, rule: NetworkAlertRule) =>
    requestJson<{ deleted: boolean }>(`${base(home)}/alert-rules/${encodeURIComponent(rule.id)}`, {
      method: "DELETE",
      headers: { "Content-Type": "application/json", ...csrfHeaders() },
      body: JSON.stringify({ family: "network", expected_revision: rule.revision }),
    }),
  history: (home: string, cursor: AlertCursor | null) => {
    const query = new URLSearchParams({ limit: "50" });
    if (cursor) {
      query.set("before_matched_at", cursor[0]);
      query.set("before_id", cursor[1]);
    }
    return get<{
      rows: AlertHistoryRow[];
      next: AlertCursor | null;
      storage?: {
        skipped_observations: number;
        skipped_saturated: boolean;
        last_skipped_at: string | null;
      };
    }>(`${base(home)}/alert-history?${query}`);
  },
};
