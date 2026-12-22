import type { ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { networkQueries } from "@/api/queries/network";
import type { NetworkDevice } from "@/api/types";
import { RetryButton } from "@/components/common/ActionNotice";
import { SectionEmpty } from "@/components/common/SectionCard";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { deviceOptions, type DeviceOption } from "./deviceOptions";

/** Renders a per-device card once the household's devices are known, with at least one to pick from. */
export function WithHouseholdDevices({
  title,
  householdId,
  savedIds,
  children,
}: {
  title: string;
  householdId: string;
  /** Devices that already have settings, listed even when the device itself is gone. */
  savedIds: string[];
  children: (devices: NetworkDevice[], options: DeviceOption[]) => ReactNode;
}) {
  const inventory = useQuery(networkQueries.devices(householdId));
  if (!inventory.data)
    return (
      <SettingsSection
        title={title}
        action={inventory.isError ? <RetryButton onClick={() => void inventory.refetch()} /> : null}
      >
        <SectionEmpty>{inventory.isError ? "Couldn’t load devices" : "Loading…"}</SectionEmpty>
      </SettingsSection>
    );
  const { devices } = inventory.data;
  const options = deviceOptions(devices, savedIds);
  if (options.length === 0)
    return (
      <SettingsSection title={title}>
        <SectionEmpty>No devices in this household yet</SectionEmpty>
      </SettingsSection>
    );
  return children(devices, options);
}
