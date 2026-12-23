/** Stand-ins for an app name while nobody was in one. */
export const IDLE_APP = "__idle__";
export const OFF_APP = "__off__";

/** Away from the device, or the device was not connected. */
export const isAbsent = (appName: string) => appName === IDLE_APP || appName === OFF_APP;

const MINUTE = 60_000;
/** A connection replaced within this never counts as off; it also covers clocks that differ a little. */
const HANDOVER_MS = 2 * MINUTE;
/** A connection that ended at least this long before the next was seen to end, not just replaced. */
const REPLACED_MS = 3_000;
/** Silence this long before a reconnect means the server noticed the lost connection late. */
const SILENCE_MS = 10 * MINUTE;
/** Without any connection history, silence longer than this is not counted as use. */
const UNKNOWN_SILENCE_MS = 4 * 60 * MINUTE;
/** The agent reports "idle" once a minute has passed without input. */
const IDLE_AFTER_MS = MINUTE;

export interface Span {
  from: number;
  to: number;
}

export interface Absence extends Span {
  app: typeof IDLE_APP | typeof OFF_APP;
}

export interface PresenceInput {
  /** When a window came to the front or a page was opened. */
  events: number[];
  /** When something was typed. */
  keys: number[];
  /** The agent's idle and active reports. */
  activity: { type: string; at: number }[];
  /** The device's connections; `to` is null while open, or when its end was never recorded. */
  connections: { from: number; to: number | null }[];
  /** Whether the device is connected now, when known. */
  online?: boolean;
  lastDisconnectedAt?: number | null;
  now: number;
}

/** What is left of `span` outside `cuts`, which must be sorted and must not overlap. */
export function subtractSpans(span: Span, cuts: readonly Span[]): Span[] {
  const left: Span[] = [];
  let from = span.from;
  for (const cut of cuts) {
    if (cut.to <= from) continue;
    if (cut.from >= span.to) break;
    if (cut.from > from) left.push({ from, to: cut.from });
    from = cut.to;
  }
  if (from < span.to) left.push({ from, to: span.to });
  return left;
}

/** The last of the ascending `times` at or before `limit`. */
function lastBefore(times: readonly number[], limit: number): number | null {
  let low = 0;
  let high = times.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (times[middle] <= limit) low = middle + 1;
    else high = middle;
  }
  return low > 0 ? times[low - 1] : null;
}

const ascending = (times: number[]) => [...times].sort((a, b) => a - b);

/**
 * Time without a connection. `recorded` comes from the connection log. `inferred` is where the log
 * cannot be right: no end was stored, or it was only noticed when the device came back, as after
 * sleep. There the device counts as off from the last thing it sent.
 */
function offSpans(input: PresenceInput, signs: number[]): { recorded: Span[]; inferred: Span[] } {
  const { now, online, lastDisconnectedAt } = input;
  const connections = [...input.connections].sort((a, b) => a.from - b.from);
  const recorded: Span[] = [];
  const inferred: Span[] = [];

  connections.forEach((connection, index) => {
    const next = connections[index + 1];
    if (!next) return;
    if (connection.to !== null && next.from - connection.to >= REPLACED_MS) {
      if (next.from - connection.to >= HANDOVER_MS)
        recorded.push({ from: connection.to, to: next.from });
      return;
    }
    const heard = Math.max(lastBefore(signs, next.from - HANDOVER_MS) ?? 0, connection.from);
    if (next.from - heard > SILENCE_MS) inferred.push({ from: heard, to: next.from });
  });

  const latest = connections[connections.length - 1];
  const heard = signs[signs.length - 1] ?? now;
  if (online !== true && latest?.to != null) recorded.push({ from: latest.to, to: now });
  else if (online === false)
    recorded.push({ from: Math.max(lastDisconnectedAt ?? heard, latest?.from ?? 0), to: now });

  // Older than the connection log goes: only a very long silence says anything.
  const knownFrom = connections[0]?.from ?? (online === undefined ? now : heard);
  const known = [...signs.filter((at) => at < knownFrom), knownFrom];
  known.forEach((at, index) => {
    const next = known[index + 1];
    if (next !== undefined && next - at > UNKNOWN_SILENCE_MS) inferred.push({ from: at, to: next });
  });

  return { recorded, inferred: inferred.sort((a, b) => a.from - b.from) };
}

/** Time between the agent's "idle" and "active" reports, allowing for either getting lost. */
function idleSpans(input: PresenceInput, signs: number[]): Span[] {
  const reports = [...input.activity].sort((a, b) => a.at - b.at);
  const events = ascending(input.events);
  type Step = { at: number; kind: "afk" | "active" | "key" | "connect"; report: number };
  const steps: Step[] = [
    ...reports.flatMap((r, report): Step[] =>
      r.type === "afk" || r.type === "active" ? [{ at: r.at, kind: r.type, report }] : [],
    ),
    ...input.keys.map((at): Step => ({ at, kind: "key", report: -1 })),
    ...input.connections.map((c): Step => ({ at: c.from, kind: "connect", report: -1 })),
  ].sort((a, b) => a.at - b.at);

  const spans: Span[] = [];
  let since: number | null = null;
  const end = (at: number) => {
    if (since !== null && at > since) spans.push({ from: since, to: at });
    since = null;
  };
  for (const step of steps) {
    if (step.kind === "afk") since ??= step.at;
    else if (step.kind === "active") {
      if (since === null) {
        // Its "idle" is missing: nobody was there since the last thing that happened.
        const last = lastBefore(signs, step.at - 1);
        if (last !== null && step.at - last > IDLE_AFTER_MS) since = last;
      }
      end(step.at);
    } else if (since === null) continue;
    // What was typed just before going idle can arrive with the same second.
    else if (step.kind === "key") {
      if (step.at - since > 5_000) end(step.at);
    } else if (restartedAt(step.at, reports, events)) end(step.at);
  }
  end(input.now);
  return spans;
}

/**
 * Whether the agent started afresh with this connection, forgetting that nobody was there. One that
 * kept running only reports "active" next; a new one says "idle" first, or its windows keep changing.
 */
function restartedAt(at: number, reports: PresenceInput["activity"], events: number[]): boolean {
  const next = reports.find((report) => report.at > at);
  if (next) return next.type === "afk";
  return (events[events.length - 1] ?? 0) > at + HANDOVER_MS;
}

/** When nobody used the device, in order and without overlaps: away, or off. */
export function absences(input: PresenceInput): Absence[] {
  const signs = ascending([
    ...input.events,
    ...input.keys,
    ...input.activity.map((report) => report.at),
  ]);
  const { recorded, inferred } = offSpans(input, signs);
  const idle = idleSpans(input, signs).flatMap((span) => subtractSpans(span, recorded));
  const known = [...recorded, ...idle].sort((a, b) => a.from - b.from);
  const off = [...recorded, ...inferred.flatMap((span) => subtractSpans(span, known))];
  return [
    ...off.map((span) => ({ ...span, app: OFF_APP }) as const),
    ...idle.map((span) => ({ ...span, app: IDLE_APP }) as const),
  ]
    .filter((span) => span.to > span.from)
    .sort((a, b) => a.from - b.from);
}
