import type { ReactNode } from "react";
import { SectionCard } from "@/components/common/SectionCard";
import { TimeAgo } from "@/features/network/components/TimeAgo";
import { matchText } from "@/features/devices/lib/format";
import type { DnsView } from "@/features/network/runtime/types";
import { cn } from "@/lib/utils";

type Ready<K extends keyof DnsView> = Extract<DnsView[K], { state: "ready" }>["data"];

const MODE: Record<Ready<"upstreams">["mode"], string> = {
  sequential: "One at a time, in order",
  parallel: "All at once, first answer wins",
  fastest: "Whichever answers fastest",
};

const TRANSPORT: Record<string, string> = {
  doh: "HTTPS",
  dot: "TLS",
  doq: "QUIC",
  h3: "HTTP/3",
};
const transportName = (id: string) => TRANSPORT[id.toLowerCase()] ?? id.toUpperCase();

const COVERAGE_TEXT: Record<Ready<"encrypted">[number]["coverage"], string> = {
  enforced: "On",
  offline: "Not answering",
  unsupported: "Not supported",
  unknown: "Unknown",
  bypassed: "Bypassed",
};

/** A name and one read-only value. */
export function FactRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[minmax(0,14rem)_minmax(0,1fr)] items-baseline gap-4 px-5 py-3 text-sm">
      <span className="truncate font-medium" title={label}>
        {label}
      </span>
      <span className="min-w-0 break-words text-muted-foreground tabular-nums">{children}</span>
    </div>
  );
}

/** Lists that hold nothing are left out. */
function ListFact({ label, items }: { label: string; items: string[] | undefined }) {
  return items?.length ? <FactRow label={label}>{items.join(", ")}</FactRow> : null;
}

export function UpstreamsCard({ upstreams }: { upstreams: Ready<"upstreams"> }) {
  return (
    <SectionCard rows title="DNS servers on the gateway">
      {(upstreams.servers ?? []).map((server) => (
        <div
          key={server.address}
          className="grid grid-cols-[minmax(0,14rem)_4rem_minmax(0,1fr)] items-baseline gap-4 px-5 py-3 text-sm"
        >
          <span className="truncate font-medium tabular-nums" title={server.address}>
            {server.address}
          </span>
          <span className="text-muted-foreground">{transportName(server.protocol)}</span>
          <span className={cn(server.healthy ? "text-success" : "text-destructive")}>
            {server.healthy ? "Answering" : "Not answering"}
          </span>
        </div>
      ))}
      {upstreams.mode ? <FactRow label="Order">{MODE[upstreams.mode]}</FactRow> : null}
      <ListFact label="Used to find servers" items={upstreams.bootstrap} />
      <ListFact label="Fallback" items={upstreams.fallback} />
    </SectionCard>
  );
}

export function FilteringCard({ filtering }: { filtering: Ready<"filtering"> }) {
  if (filtering.allow.length + filtering.block.length === 0) return null;
  return (
    <SectionCard rows title="Rules on the gateway">
      <ListFact label="Always allowed" items={filtering.allow.map(matchText)} />
      <ListFact label="Blocked" items={filtering.block.map(matchText)} />
    </SectionCard>
  );
}

export function EncryptedCard({ encrypted }: { encrypted: Ready<"encrypted"> }) {
  if (encrypted.length === 0) return null;
  return (
    <SectionCard rows title="Encrypted DNS">
      {encrypted.map((entry) => (
        <FactRow key={entry.transport} label={transportName(entry.transport)}>
          {COVERAGE_TEXT[entry.coverage]}
          {entry.certificateExpiresAt ? (
            <span className="ml-6">
              Certificate expires <TimeAgo iso={entry.certificateExpiresAt} />
            </span>
          ) : null}
        </FactRow>
      ))}
    </SectionCard>
  );
}
