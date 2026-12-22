import { auditTone, formatAuditCommand, humanizeName } from "./auditActions";

export interface AuditDetailPair {
  label: string;
  value: string;
}

const LABELS: Record<string, string> = {
  cmd_type: "Command",
  exe_pattern: "App",
  kind: "Source",
  max_kb: "Max KB",
  agent_id: "Agent",
  retry_after_secs: "Retry after (seconds)",
  timeout_secs: "Timeout (seconds)",
};

/** Values that are machine words ("module_not_authorized") rather than something a person typed. */
const MACHINE_KEYS = new Set(["error", "reason", "code"]);

function tryParseObject(text: string): Record<string, unknown> | null {
  const t = text.trim();
  if (!t.startsWith("{")) return null;
  try {
    const parsed: unknown = JSON.parse(t);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null;
  } catch {
    return null;
  }
}

/** The readable part of a `{code, message}` error. */
function errorObjectText(error: Record<string, unknown>): string | null {
  if (typeof error.message === "string" && error.message.trim()) return error.message.trim();
  const code = error.code ?? error.error;
  return typeof code === "string" && code.trim() ? humanizeName(code) : null;
}

function formatValue(key: string, value: unknown): string {
  if (value === null || value === undefined) return "none";
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "string") {
    // Errors often arrive as a JSON-encoded `{code, message}` string.
    const parsed = tryParseObject(value);
    const text = parsed && errorObjectText(parsed);
    if (text) return text;
    if (key === "cmd_type") return formatAuditCommand(value);
    return MACHINE_KEYS.has(key) && /^[a-z0-9_]+$/.test(value) ? humanizeName(value) : value;
  }
  if (typeof value === "object") {
    const text = key === "error" ? errorObjectText(value as Record<string, unknown>) : null;
    return text ?? JSON.stringify(value);
  }
  return String(value);
}

/** Turn an audit record's raw detail payload into labelled pairs. */
export function formatAuditDetail(action: string, detail: unknown): { pairs: AuditDetailPair[] } {
  if (typeof detail === "string") {
    const text = detail.trim();
    return { pairs: text ? [{ label: "Detail", value: text }] : [] };
  }
  if (!detail || typeof detail !== "object" || Array.isArray(detail)) return { pairs: [] };

  const record = detail as Record<string, unknown>;
  const keys = Object.keys(record).filter((key) => record[key] !== null);
  // Paging parameters alone say nothing worth showing.
  if (keys.every((k) => k === "limit" || k === "offset")) return { pairs: [] };

  if (action === "view_agent_logs" && typeof record.kind === "string") {
    const pairs = [{ label: "Source", value: record.kind }];
    if (record.max_kb) pairs.push({ label: "Max KB", value: String(record.max_kb) });
    return { pairs };
  }
  return {
    pairs: keys.map((k) => ({
      label: LABELS[k] ?? humanizeName(k),
      value: formatValue(k, record[k]),
    })),
  };
}

/** What a record was about, most telling first. Ids are left for the details. */
const SUBJECT_KEYS = [
  "name",
  "label",
  "label_en",
  "new_username",
  "display_name",
  "requested_name",
  "username",
  "agent_name",
  "module",
  "cmd_type",
  "exe_pattern",
  "path",
  "script",
  "url",
  "category_key",
  "role",
  "action",
  "reason",
  "channel",
  "kind",
];
const SUBJECTS_SHOWN = 2;

/** The one or two facts shown on a record's line; a failure says why instead. */
export function auditFacts(status: string, detail: unknown): string[] {
  const record =
    detail && typeof detail === "object" && !Array.isArray(detail)
      ? (detail as Record<string, unknown>)
      : {};
  if (auditTone(status) !== "ok") {
    const key = ["error", "reason", "code"].find((k) => record[k]);
    if (key) return [formatValue(key, record[key])];
    return [auditTone(status) === "rejected" ? "Rejected" : "Failed"];
  }
  const facts: string[] = [];
  if (typeof record.blocked === "boolean") facts.push(record.blocked ? "Blocked" : "Allowed");
  if (typeof record.enabled === "boolean") facts.push(record.enabled ? "On" : "Off");
  for (const key of SUBJECT_KEYS) {
    const value = record[key];
    if (typeof value !== "string" || !value.trim()) continue;
    facts.push(key === "action" ? humanizeName(value) : formatValue(key, value));
  }
  return facts.slice(0, SUBJECTS_SHOWN);
}
