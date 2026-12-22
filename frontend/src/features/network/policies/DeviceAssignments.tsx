import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { networkQueries, usePolicyCurrent, usePolicyMutations } from "@/api/queries/network";
import { errorText } from "@/api";
import type { DisableDeviceProfilesResult } from "@/api/types";
import { ConfirmDeleteDialog } from "@/components/common/ConfirmDeleteDialog";
import { ComposerSection } from "./ComposerSection";
import type { EditorProfile, EditorAssignments } from "./policyDraft";

/** Select value for "no profile of its own". */
const FALLBACK = "__fallback__";

/**
 * Which device uses which profile. A device that is not assigned, and any device a gateway does not know,
 * uses the profile for everything else (which can allow nothing itself). Once a revision manages this,
 * later revisions must carry it, so "Stop managing" is its own saved step.
 */
export function DeviceAssignments({
  household,
  assignments,
  profiles,
  locked,
  onChange,
}: {
  household: string;
  assignments: EditorAssignments | null;
  profiles: EditorProfile[];
  /** The current revision already manages assignments, so this one must too. */
  locked: boolean;
  onChange: (next: EditorAssignments | null) => void;
}) {
  const devices = useQuery(networkQueries.devices(household));
  const current = usePolicyCurrent(household);
  const gateways = useQuery(networkQueries.gateways(household));
  const { disableDeviceProfiles } = usePolicyMutations(household);
  const [confirming, setConfirming] = useState(false);
  const [outcome, setOutcome] = useState<DisableDeviceProfilesResult | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const named = profiles.filter((p) => p.profileId !== "");
  const fallbackChoices = named.filter((p) => p.rules.every((r) => r.effect !== "allow"));

  if (assignments === null) {
    return (
      <ComposerSection title="Devices">
        <p className="text-sm text-muted-foreground">
          {named.length === 0
            ? "Add a device profile first, then choose which devices use it."
            : "Profiles aren’t attached to devices yet."}
        </p>
        {named.length === 0 ? null : (
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => onChange({ byDevice: {}, fallback: "" })}
          >
            Assign devices
          </Button>
        )}
      </ComposerSection>
    );
  }

  const stopManaging = () => {
    const head = current.data?.policy.revision;
    if (head === undefined) return;
    setFailure(null);
    setOutcome(null);
    disableDeviceProfiles
      .mutateAsync({
        expected_revision: head,
        source_revision: head,
        intent: "disable_managed_device_profile_selection",
      })
      .then(setOutcome)
      .catch((e: unknown) => setFailure(errorText(e)))
      .finally(() => setConfirming(false));
  };

  return (
    <ComposerSection title="Devices">
      <ul className="divide-y divide-border/50">
        <DeviceProfileAssignments
          devices={devices}
          assignments={assignments}
          onChange={onChange}
          named={named}
        />
        <li className="flex flex-wrap items-center justify-between gap-3 py-2.5">
          <span className="text-sm">
            All other devices
            {fallbackChoices.length === 0 ? (
              <span className="block text-[0.8125rem] text-muted-foreground">
                Needs a profile without allow rules.
              </span>
            ) : null}
          </span>
          <Select
            value={assignments.fallback}
            onValueChange={(v) =>
              onChange({ ...assignments, fallback: (v as string | null) ?? "" })
            }
          >
            <SelectTrigger aria-label="Profile for all other devices" className="w-52">
              <SelectValue placeholder="Choose a profile" />
            </SelectTrigger>
            <SelectContent>
              {fallbackChoices.map((p) => (
                <SelectItem key={p.key} value={p.profileId}>
                  {p.profileId}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </li>
      </ul>

      <Button
        type="button"
        variant="ghost"
        size="sm"
        onClick={() => (locked ? setConfirming(true) : onChange(null))}
      >
        Stop assigning devices
      </Button>
      {failure ? (
        <p role="alert" className="text-xs font-medium text-destructive">
          {failure}
        </p>
      ) : null}
      {outcome ? <StoppedNotice outcome={outcome} gateways={gateways} /> : null}
      <ConfirmDeleteDialog
        open={confirming}
        pending={disableDeviceProfiles.isPending}
        title="Stop assigning devices?"
        confirmLabel="Stop assigning"
        onClose={() => setConfirming(false)}
        onConfirm={stopManaging}
      >
        This saves a new revision right away. Changes in this form aren’t included.
      </ConfirmDeleteDialog>
    </ComposerSection>
  );
}

function DeviceProfileAssignments({
  devices,
  assignments,
  onChange,
  named,
}: {
  devices: import("@tanstack/react-query").UseQueryResult<
    { devices: import("@/api/types").NetworkDevice[] },
    Error
  >;
  assignments: EditorAssignments;
  onChange: (next: EditorAssignments | null) => void;
  named: EditorProfile[];
}) {
  return (
    <>
      {devices.isPending ? (
        <li className="py-3 text-sm text-muted-foreground">Loading devices…</li>
      ) : null}
      {(devices.data?.devices ?? []).map((device) => {
        const chosen = assignments.byDevice[device.id];
        return (
          <li key={device.id} className="flex flex-wrap items-center justify-between gap-3 py-2.5">
            <span className="min-w-0 truncate text-sm">{device.label}</span>
            <Select
              value={chosen ?? FALLBACK}
              onValueChange={(v) => {
                const next = { ...assignments.byDevice };
                if (v === FALLBACK || v === null) delete next[device.id];
                else next[device.id] = v as string;
                onChange({ ...assignments, byDevice: next });
              }}
            >
              <SelectTrigger aria-label={`Profile for ${device.label}`} className="w-52">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={FALLBACK}>Same as other devices</SelectItem>
                {named.map((p) => (
                  <SelectItem key={p.key} value={p.profileId}>
                    {p.profileId}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </li>
        );
      })}
      {Object.entries(assignments.byDevice)
        .filter(([id]) => devices.data && !devices.data.devices.some((d) => d.id === id))
        .map(([id, name]) => (
          <li key={id} className="flex flex-wrap items-center justify-between gap-3 py-2.5">
            <span className="text-sm text-destructive">A deleted device still uses “{name}”.</span>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => {
                const next = { ...assignments.byDevice };
                delete next[id];
                onChange({ ...assignments, byDevice: next });
              }}
            >
              Remove
            </Button>
          </li>
        ))}
    </>
  );
}

function StoppedNotice({
  outcome,
  gateways,
}: {
  outcome: DisableDeviceProfilesResult;
  gateways: import("@tanstack/react-query").UseQueryResult<
    { gateways: import("@/api/types").NetworkGateway[] },
    Error
  >;
}) {
  const behind = outcome.gateways_still_pinned_to_managed.map(
    (id) => gateways.data?.gateways.find((g) => g.id === id)?.label ?? "a gateway",
  );
  return (
    <p role="status" className="text-[0.8125rem] text-muted-foreground">
      Saved as revision {outcome.revision}.{" "}
      {behind.length > 0 ? (
        <span className="text-warning">Assign it to {behind.join(", ")} to use it.</span>
      ) : null}
    </p>
  );
}
