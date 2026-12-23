/** A picture this old is no longer worth calling live. */
const UNCHANGED_MS = 60_000;

/** The time the screen last changed ("10:46"), or null while its picture is recent or unknown. */
export function screenUnchangedSince(capturedAt: string | null, now: number): string | null {
  const at = Date.parse(capturedAt ?? "");
  if (Number.isNaN(at) || now - at <= UNCHANGED_MS) return null;
  const captured = new Date(at);
  const today = captured.toDateString() === new Date(now).toDateString();
  return captured.toLocaleString([], {
    ...(today ? {} : { weekday: "short" }),
    hour: "numeric",
    minute: "2-digit",
  });
}
