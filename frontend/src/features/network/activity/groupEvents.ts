import { dayKey } from "@/features/activity/sessionTimeline";
import type { NetworkEvent } from "@/features/network/runtime/types";
import { eventDecision } from "./evidenceLib";

/** One line of the log: the same device asking for the same name with the same result, newest first. */
export interface EventGroup {
  events: [NetworkEvent, ...NetworkEvent[]];
}

/** Repeats with nothing between them belong together this long after each other. */
const REPEAT_GAP_MS = 5 * 60_000;
/** Pages ask for many names at once, so the A and AAAA lookup of one name may have others between. */
const PAIR_GAP_MS = 5_000;

/** What has to match for two lookups to be the same thing. The record type (A, AAAA) may differ. */
function signature(event: NetworkEvent): string {
  const { dns } = event;
  const device =
    event.deviceId ?? dns?.clientAddress ?? event.clientAddress ?? dns?.clientHostname ?? "";
  return JSON.stringify([
    device,
    event.subject.toLowerCase(),
    eventDecision(event),
    event.reason,
    dns?.filterSourceId ?? "",
    dayKey(new Date(event.at)),
  ]);
}

/**
 * Puts immediately repeated lookups on one line. Whether two lookups belong together depends only on
 * those two, so new lookups on top and older pages below never split or reshuffle the lines between.
 */
export function groupEvents(events: readonly NetworkEvent[]): EventGroup[] {
  const groups: EventGroup[] = [];
  const latest = new Map<string, { group: EventGroup; index: number; at: number }>();
  events.forEach((event, index) => {
    const at = Date.parse(event.at);
    // A withheld name says nothing about being the same lookup.
    const key = event.subject && Number.isFinite(at) ? signature(event) : null;
    const previous = key === null ? undefined : latest.get(key);
    const gap = previous ? previous.at - at : Infinity;
    if (previous && gap <= (previous.index === index - 1 ? REPEAT_GAP_MS : PAIR_GAP_MS)) {
      previous.group.events.push(event);
      previous.index = index;
      previous.at = at;
      return;
    }
    const group: EventGroup = { events: [event] };
    groups.push(group);
    if (key !== null) latest.set(key, { group, index, at });
  });
  return groups;
}
