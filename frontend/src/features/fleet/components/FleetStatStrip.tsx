import { ArrowUpCircle } from "lucide-react";

interface Props {
  /** Devices whose agent is behind the latest release. */
  updates: number;
}

/**
 * The status tabs under the page header already carry the All / Active / Away / Offline counts, so
 * this only surfaces what they don't: how many agents are behind the latest release.
 */
export function FleetStatStrip({ updates }: Props) {
  if (updates <= 0) return null;
  return (
    <div
      role="status"
      className="flex items-center gap-2 rounded-lg border border-warning/30 bg-warning/5 px-3 py-2 text-sm text-muted-foreground"
    >
      <ArrowUpCircle className="size-4 shrink-0 text-warning" aria-hidden="true" />
      <span>
        <span className="font-medium text-foreground tabular-nums">{updates}</span>{" "}
        {updates === 1 ? "device needs" : "devices need"} an agent update
      </span>
    </div>
  );
}
