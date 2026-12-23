import type { ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import { agentQueries } from "@/api/queries/agents";
import type { AgentInfo } from "@/api/types";
import { cn } from "@/lib/utils";
import { ActionNotice, RetryButton } from "@/components/common/ActionNotice";
import { CopyValue } from "@/components/common/CopyValue";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { ResourceHistory } from "@/features/agent-detail/components/ResourceHistory";
import { shortUserName } from "@/features/fleet/lib/fleetUtils";
import {
  capabilityLabel,
  capabilityValueTone,
  type CapabilityKey,
} from "@/features/agent-detail/lib/agentCapabilities";
import {
  driveUsage,
  formatDisplays,
  formatGb,
  formatMemoryGb,
  formatProcessor,
  mountAddsInfo,
  partitionAdapters,
  partitionIpAddresses,
  presentFacts,
  uniqueValues,
  type Fact,
} from "@/features/agent-detail/lib/specs";

type Adapter = NonNullable<AgentInfo["adapters"]>[number];

/** Label over value, in columns; identifiers and paths copy with one press. */
function FactGrid({ facts }: { facts: Fact[] }) {
  return (
    <dl className="grid gap-x-8 gap-y-4 px-5 py-4 sm:grid-cols-2 lg:grid-cols-3">
      {facts.map((fact) => (
        <div key={fact.label} className="min-w-0">
          <dt className="text-sm text-muted-foreground">{fact.label}</dt>
          <dd className="text-sm font-medium wrap-break-word">
            {fact.copy ? (
              <CopyValue text={fact.value} label={fact.label.toLowerCase()} />
            ) : (
              fact.value
            )}
          </dd>
        </div>
      ))}
    </dl>
  );
}

/** A row that opens to show what is rarely needed. */
function Fold({ title, children }: { title: string; children: ReactNode }) {
  return (
    <details className="group">
      <summary className="flex h-12 cursor-pointer list-none items-center justify-between gap-3 px-5 text-sm font-medium outline-none hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset [&::-webkit-details-marker]:hidden">
        {title}
        <ChevronDown
          className="size-4 shrink-0 text-muted-foreground group-open:rotate-180"
          aria-hidden="true"
        />
      </summary>
      {children}
    </details>
  );
}

export function SpecsTab({
  agentId,
  cachedInfo,
}: {
  agentId: string;
  cachedInfo?: AgentInfo | null;
}) {
  // Live info pushed over the WebSocket wins; otherwise fetch the last stored snapshot.
  const infoQuery = useQuery({ ...agentQueries.info(agentId), enabled: !cachedInfo });
  const info: AgentInfo | null = cachedInfo || infoQuery.data?.info || null;
  return (
    <div className="flex flex-col gap-6">
      {info ? <SystemSpecs info={info} /> : null}
      {!info && infoQuery.isError ? (
        <ActionNotice
          title="Couldn’t load the specs"
          action={<RetryButton onClick={() => void infoQuery.refetch()} />}
        />
      ) : null}
      {/* Its own data: an offline device without specs can still have usage to show. */}
      <ResourceHistory agentId={agentId} />
      {info ? (
        <>
          <DriveSpecs info={info} />
          <NetworkSpecs info={info} />
          <MoreSpecs info={info} />
        </>
      ) : null}
    </div>
  );
}

function SystemSpecs({ info }: { info: AgentInfo }) {
  const facts = presentFacts([
    {
      label: "Model",
      value: [info.system_manufacturer, info.system_model].filter(Boolean).join(" "),
    },
    { label: "System", value: [info.os_name, info.os_version].filter(Boolean).join(" ") },
    { label: "Processor", value: formatProcessor(info) },
    { label: "Memory", value: formatMemoryGb(info.memory_total_mb) },
    { label: "Displays", value: formatDisplays(info.monitors) },
    { label: "Signed in", value: shortUserName(info.current_user) || "Nobody" },
  ]);
  return (
    <SectionCard rows title="Specs">
      {facts.length > 0 ? (
        <FactGrid facts={facts} />
      ) : (
        <SectionEmpty>Nothing reported</SectionEmpty>
      )}
    </SectionCard>
  );
}

function usageTone(pct: number): string {
  if (pct >= 90) return "bg-destructive";
  if (pct >= 80) return "bg-warning";
  return "bg-primary";
}

function DriveSpecs({ info }: { info: AgentInfo }) {
  const drives = info.drives ?? [];
  if (drives.length === 0) return null;
  return (
    <SectionCard rows title="Storage">
      {drives.map((drive, idx) => {
        const usage = driveUsage(drive);
        const name = drive.name || drive.mount_point || `Drive ${idx + 1}`;
        return (
          <div
            key={`${drive.mount_point ?? ""}|${drive.name ?? ""}`}
            className="space-y-2.5 px-5 py-4"
          >
            <div className="flex items-baseline justify-between gap-4 text-sm">
              <span className="min-w-0 truncate font-medium" title={drive.file_system ?? undefined}>
                {name}
                {mountAddsInfo(drive) ? (
                  <span className="ml-2 font-normal text-muted-foreground">
                    {drive.mount_point}
                  </span>
                ) : null}
              </span>
              <span className="shrink-0 text-muted-foreground tabular-nums">
                {usage.total > 0
                  ? `${formatGb(usage.free)} free of ${formatGb(usage.total)}`
                  : "Size unknown"}
              </span>
            </div>
            {usage.total > 0 ? (
              <div
                className="h-2 overflow-hidden rounded-full bg-muted"
                role="progressbar"
                aria-label={`${name} used`}
                aria-valuenow={usage.pct}
                aria-valuemin={0}
                aria-valuemax={100}
              >
                <div
                  className={cn("h-full rounded-full", usageTone(usage.pct))}
                  style={{ width: `${usage.pct}%` }}
                />
              </div>
            ) : null}
          </div>
        );
      })}
    </SectionCard>
  );
}

const adapterKey = (adapter: Adapter) =>
  `${adapter.name ?? ""}|${adapter.mac ?? ""}|${(adapter.ips ?? []).join(",")}`;

function AdapterRow({ adapter, index }: { adapter: Adapter; index: number }) {
  const { v4, v6 } = partitionIpAddresses(adapter.ips ?? []);
  const mac = adapter.mac?.trim();
  return (
    <div className="space-y-3 px-5 py-4">
      <h4 className="truncate text-sm font-medium" title={adapter.description?.trim() || undefined}>
        {adapter.name || `Adapter ${index + 1}`}
      </h4>
      <dl className="grid grid-cols-2 gap-x-8 gap-y-3 lg:grid-cols-4">
        <AdapterValues
          label="IP address"
          values={v4.length > 0 ? v4 : v6}
          more={v4.length > 0 ? v6 : []}
        />
        <AdapterValues label="Gateway" values={uniqueValues(adapter.gateways)} />
        <AdapterValues label="DNS" values={uniqueValues(adapter.dns)} />
        <AdapterValues label="MAC address" values={mac ? [mac] : []} />
      </dl>
    </div>
  );
}

/** `more` are the IPv6 addresses behind an IPv4 one: long, rarely wanted, so one press away. */
function AdapterValues({
  label,
  values,
  more = [],
}: {
  label: string;
  values: string[];
  more?: string[];
}) {
  if (values.length === 0) return null;
  return (
    <div className="min-w-0">
      <dt className="text-sm text-muted-foreground">{label}</dt>
      <dd className="flex flex-col items-start">
        {values.map((value) => (
          <CopyValue key={value} text={value} label={label} mono />
        ))}
        {more.length > 0 ? (
          <details className="text-sm">
            <summary className="cursor-pointer text-muted-foreground hover:text-foreground">
              IPv6
            </summary>
            {more.map((value) => (
              <CopyValue key={value} text={value} label="IPv6 address" mono />
            ))}
          </details>
        ) : null}
      </dd>
    </div>
  );
}

function NetworkSpecs({ info }: { info: AgentInfo }) {
  const { active, inactive } = partitionAdapters(info.adapters ?? []);
  if (active.length + inactive.length === 0) return null;
  return (
    <SectionCard rows title="Network">
      {active.length === 0 ? <SectionEmpty>Not connected</SectionEmpty> : null}
      {active.map((adapter, idx) => (
        <AdapterRow key={adapterKey(adapter)} adapter={adapter} index={idx} />
      ))}
      {inactive.length > 0 ? (
        <Fold title={`Unused adapters (${inactive.length})`}>
          <div className="divide-y divide-border/50 border-t border-border/50">
            {inactive.map((adapter, idx) => (
              <AdapterRow key={adapterKey(adapter)} adapter={adapter} index={active.length + idx} />
            ))}
          </div>
        </Fold>
      ) : null}
    </SectionCard>
  );
}

const TONE_CLASS = { ok: "", caution: "text-warning", off: "text-muted-foreground" } as const;

/** Identifiers, paths and what the agent may do: for support, not for a daily look. */
function MoreSpecs({ info }: { info: AgentInfo }) {
  const ids = presentFacts([
    { label: "Serial number", value: info.system_serial, copy: true },
    {
      label: "Motherboard",
      value: [info.motherboard_manufacturer, info.motherboard_model].filter(Boolean).join(" "),
    },
    { label: "System build", value: info.os_long_version },
    { label: "Kernel", value: info.kernel_version },
    { label: "Time zone", value: info.timezone },
  ]);
  const install = presentFacts([
    { label: "Configured name", value: info.config_agent_name },
    { label: "Server", value: info.config_server_url, copy: true },
    { label: "Installed in", value: info.install_path, copy: true },
    { label: "Settings file", value: info.config_path, copy: true },
    { label: "Machine settings file", value: info.machine_config_path, copy: true },
    {
      label: "Password on the device",
      value:
        info.config_ui_password_set === undefined
          ? ""
          : info.config_ui_password_set
            ? "Set"
            : "Not set",
    },
  ]);
  const capabilities = Object.entries(info.capabilities ?? {})
    .map(([key, value]) => [key, `${value ?? ""}`.trim()] as const)
    .filter(([, value]) => value !== "");
  if (ids.length + install.length + capabilities.length === 0) return null;
  return (
    <SectionCard rows label="More about this device">
      {ids.length > 0 ? (
        <Fold title="Hardware">
          <FactGrid facts={ids} />
        </Fold>
      ) : null}
      {install.length > 0 ? (
        <Fold title="Agent install">
          <FactGrid facts={install} />
        </Fold>
      ) : null}
      {capabilities.length > 0 ? (
        <Fold title="What the agent can do">
          <dl className="grid gap-x-8 gap-y-2.5 px-5 py-4 text-sm sm:grid-cols-2">
            {capabilities.map(([key, value]) => (
              <div key={key} className="flex items-baseline justify-between gap-4">
                <dt className="text-muted-foreground">{capabilityLabel(key as CapabilityKey)}</dt>
                <dd className={cn("text-right", TONE_CLASS[capabilityValueTone(value)])}>
                  {value.replace(/_/g, " ")}
                </dd>
              </div>
            ))}
          </dl>
        </Fold>
      ) : null}
    </SectionCard>
  );
}
