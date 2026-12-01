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
import { HelpTip } from "@/components/common/HelpTip";
import type { EditorProfile, EditorAssignments } from "./policyDraft";

const FALLBACK = "__fallback__";

/**
 * Which device uses which device profile, published in the same revision as the profiles. A device that is
 * not assigned, and any device a gateway does not know, uses the fallback profile (which can allow nothing
 * itself). Assigning never identifies a person. Once a revision manages this, later revisions must carry
 * it: there is deliberately no way back to "not managed" here.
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

  return (
    <div className="space-y-3">
      <div className="flex items-center gap-1.5">
        <h4 className="text-sm font-medium">Which devices use which profile</h4>
        <HelpTip label="About device assignments">
          Choose the profile each device follows. A device you do not list, and any device a gateway
          does not recognise, follows the fallback profile, which must not allow anything on its
          own. Assigning a profile does not identify a person or prove who is using the device.
          Saving records your choice; it is not applied by saving, and the proxy does not receive
          policy changes yet.
        </HelpTip>
      </div>

      {assignments === null ? (
        <div className="space-y-2 rounded-xl border border-border/70 px-4 py-3">
          <p className="text-sm text-muted-foreground">
            Not managed here. The profiles above are saved but not attached to any device, so each
            gateway picks a profile from its own local setting.
          </p>
          <Button
            variant="outline"
            size="sm"
            disabled={named.length === 0}
            onClick={() => onChange({ byDevice: {}, fallback: "" })}
          >
            Manage devices from here
          </Button>
          {named.length === 0 ? (
            <p className="text-xs text-muted-foreground">Add a device profile first.</p>
          ) : null}
        </div>
      ) : (
        <div className="space-y-4 rounded-xl border border-border/70 px-4 py-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <p className="text-sm font-medium">Everything not assigned</p>
              <p className="text-[0.8125rem] text-muted-foreground">
                Devices you have not assigned and devices no gateway knows. Only profiles with no
                allow rules can be the fallback.
              </p>
            </div>
            <Select
              value={assignments.fallback}
              onValueChange={(v) =>
                onChange({ ...assignments, fallback: (v as string | null) ?? "" })
              }
            >
              <SelectTrigger aria-label="Fallback profile" className="w-52">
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
          </div>

          <DeviceProfileAssignments
            devices={devices}
            assignments={assignments}
            onChange={onChange}
            named={named}
          />

          {locked ? (
            <div className="space-y-2">
              <p className="text-xs text-muted-foreground">
                The current revision already assigns devices, so every new revision carries this. To
                stop managing them, use the button below: it saves a new revision from the current
                one without the assignments, separately from the draft above.
              </p>
              <Button variant="outline" size="sm" onClick={() => setConfirming(true)}>
                Stop managing devices…
              </Button>
              {failure ? (
                <p role="alert" className="text-xs font-medium text-destructive">
                  {failure}
                </p>
              ) : null}
              {outcome ? <ProfileAssignmentOutcome outcome={outcome} gateways={gateways} /> : null}
              <ConfirmDeleteDialog
                open={confirming}
                pending={disableDeviceProfiles.isPending}
                title="Stop managing devices?"
                confirmLabel="Stop managing"
                onClose={() => setConfirming(false)}
                onConfirm={() => {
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
                }}
              >
                This saves a new revision from the current one with the device assignments removed.
                Profiles, rules, person rules and approvals stay as they are. Gateways keep using
                whatever revision they are pinned to until you change it.
              </ConfirmDeleteDialog>
            </div>
          ) : (
            <Button variant="ghost" size="sm" onClick={() => onChange(null)}>
              Don’t manage devices in this revision
            </Button>
          )}
        </div>
      )}
    </div>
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
    <ul className="divide-y divide-border/50">
      {devices.isPending ? (
        <li className="py-3 text-sm text-muted-foreground">Loading devices…</li>
      ) : null}
      {(devices.data?.devices ?? []).map((device) => {
        const chosen = assignments.byDevice[device.id];
        return (
          <li key={device.id} className="flex flex-wrap items-center justify-between gap-3 py-2.5">
            <span className="min-w-0 text-sm">
              <span className="font-medium">{device.label}</span>
              <span className="text-muted-foreground"> / {device.device_type}</span>
            </span>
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
                <SelectItem value={FALLBACK}>
                  Use the fallback{assignments.fallback ? ` (${assignments.fallback})` : ""}
                </SelectItem>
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
            <span className="text-sm text-destructive">
              A device that is no longer in this household ({id.slice(0, 8)}…) is assigned to “
              {name}”. Remove it before publishing.
            </span>
            <Button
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
    </ul>
  );
}

function ProfileAssignmentOutcome({
  outcome,
  gateways,
}: {
  outcome: DisableDeviceProfilesResult;
  gateways: import("@tanstack/react-query").UseQueryResult<
    { gateways: import("@/api/types").NetworkGateway[] },
    Error
  >;
}) {
  return (
    <div role="status" className="space-y-1 text-[0.8125rem] text-muted-foreground">
      <p>
        Saved as revision {outcome.revision} without device assignments (changed:{" "}
        {outcome.changed_fields.join(", ") || "nothing"}). Not applied.
      </p>
      {outcome.gateways_still_pinned_to_managed.length > 0 ? (
        <p className="text-warning">
          Still pinned to an older managed revision:{" "}
          {outcome.gateways_still_pinned_to_managed
            .map(
              (id) =>
                gateways.data?.gateways.find((g) => g.id === id)?.label ?? `${id.slice(0, 8)}…`,
            )
            .join(", ")}
          . Disabling does not move them: set this revision as each gateway’s desired revision from
          History.
        </p>
      ) : null}
    </div>
  );
}
