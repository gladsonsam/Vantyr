import { useState } from "react";
import { Unplug } from "lucide-react";
import { errorText } from "@/api";
import { useEndEnrolledDevice, useRegisterEnrollDevice } from "@/api/queries/network";
import {
  NETWORK_SELF_DEVICE_TYPES,
  type NetworkOwnDevice,
  type NetworkSelfDeviceType,
} from "@/api/types";
import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { SectionCard, SectionEmpty } from "@/components/common/SectionCard";
import { humanizeName } from "@/features/logs/auditActions";
import { RowActions } from "@/features/network/components/RowActions";
import { FormDialog } from "@/features/network/household/FormDialog";
import { SELF_DEVICE_TYPE_LABEL, deviceTypeLabel } from "./enrollLib";

function AddDeviceForm({ household }: { household: string }) {
  const register = useRegisterEnrollDevice(household);
  const [label, setLabel] = useState("");
  const [type, setType] = useState<NetworkSelfDeviceType>("phone");
  const [shared, setShared] = useState(false);
  return (
    <FormDialog
      trigger="Add device"
      title="Add a device"
      submitLabel="Add"
      canSubmit={label.trim().length > 0}
      onSubmit={() => register.mutateAsync({ label: label.trim(), device_type: type, shared })}
      onReset={() => {
        setLabel("");
        setType("phone");
        setShared(false);
      }}
    >
      <div className="space-y-2">
        <Label htmlFor="enroll-label">Name</Label>
        <Input
          id="enroll-label"
          value={label}
          onChange={(event) => setLabel(event.target.value)}
          maxLength={80}
          placeholder="Jo’s phone"
          autoFocus
        />
      </div>
      <div className="space-y-2">
        <Label htmlFor="enroll-type">Type</Label>
        <Select value={type} onValueChange={(v) => setType(v as NetworkSelfDeviceType)}>
          <SelectTrigger id="enroll-type" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {NETWORK_SELF_DEVICE_TYPES.map((t) => (
              <SelectItem key={t} value={t}>
                {SELF_DEVICE_TYPE_LABEL[t]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      <div className="flex items-center gap-2 text-sm">
        <Checkbox
          id="enroll-shared"
          checked={shared}
          onCheckedChange={(c) => setShared(c === true)}
        />
        <Label htmlFor="enroll-shared" className="font-normal">
          Shared with other people
        </Label>
      </div>
    </FormDialog>
  );
}

/** The devices this person added, with adding and removing one. */
export function MyDevicesSection({
  household,
  devices,
}: {
  household: string;
  devices: NetworkOwnDevice[];
}) {
  const end = useEndEnrolledDevice(household);
  return (
    <SectionCard rows title="Your devices" action={<AddDeviceForm household={household} />}>
      {end.isError ? (
        <p role="alert" className="px-5 py-3 text-sm text-destructive">
          {errorText(end.error)}
        </p>
      ) : null}
      {devices.length === 0 ? <SectionEmpty>No devices yet</SectionEmpty> : null}
      {devices.map((d) => {
        const ready = d.enrollment_status === "enrolled";
        return (
          <div key={d.id} className="flex min-h-13 items-center gap-4 px-5 py-2 text-sm">
            <span className="min-w-0 flex-1 truncate font-medium">{d.label}</span>
            <span className="text-muted-foreground max-sm:hidden">
              {deviceTypeLabel(d.device_type)}
              {d.shared ? ", shared" : ""}
            </span>
            <span className={ready ? "text-success" : "text-muted-foreground"}>
              {ready ? "Ready" : humanizeName(d.enrollment_status)}
            </span>
            <RowActions
              name={d.label}
              actions={[
                {
                  label: "Remove",
                  icon: <Unplug />,
                  disabled: end.isPending,
                  confirm: { title: `Remove ${d.label}?`, detail: "It is also signed out." },
                  onSelect: () => end.mutateAsync(d.id).catch(() => undefined),
                },
              ]}
            />
          </div>
        );
      })}
    </SectionCard>
  );
}
