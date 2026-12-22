import { useState } from "react";
import { useConsumeSetupGrant, useIssueSetupGrant } from "@/api/queries/network";
import {
  NETWORK_SETUP_PURPOSES,
  type NetworkOwnDevice,
  type NetworkSetupGrantIssued,
  type NetworkSetupPurpose,
} from "@/api/types";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { FormDialog } from "@/features/network/household/FormDialog";
import { enrollErrorText, PURPOSE_LABEL } from "./enrollLib";

/** Within the server's one to ten minutes. */
const LIFETIMES = [
  { secs: 60, label: "1 minute" },
  { secs: 300, label: "5 minutes" },
  { secs: 600, label: "10 minutes" },
] as const;

const NO_DEVICE = "Add a device first.";

function Choice<T extends string>({
  id,
  label,
  placeholder,
  value,
  options,
  onChange,
}: {
  id: string;
  label: string;
  placeholder?: string;
  value: T | null;
  options: { value: T; label: string }[];
  onChange: (value: T | null) => void;
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor={id}>{label}</Label>
      <Select value={value} onValueChange={(v) => onChange(v as T | null)}>
        <SelectTrigger id={id} className="w-full">
          <SelectValue placeholder={placeholder} />
        </SelectTrigger>
        <SelectContent>
          {options.map((option) => (
            <SelectItem key={option.value} value={option.value}>
              {option.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

const deviceOptions = (devices: NetworkOwnDevice[]) =>
  devices.map((d) => ({ value: d.id, label: d.label }));
const purposeOptions = NETWORK_SETUP_PURPOSES.map((p) => ({ value: p, label: PURPOSE_LABEL[p] }));

/** Gets a short-lived setup code for one of your devices. The secret goes to `onIssued` only. */
export function NewCodeDialog({
  household,
  devices,
  onIssued,
}: {
  household: string;
  devices: NetworkOwnDevice[];
  onIssued: (issued: NetworkSetupGrantIssued) => void;
}) {
  const issue = useIssueSetupGrant(household);
  const [device, setDevice] = useState<string | null>(devices.length === 1 ? devices[0].id : null);
  const [purpose, setPurpose] = useState<NetworkSetupPurpose>("proxy_setup");
  const [secs, setSecs] = useState("300");
  return (
    <FormDialog
      trigger="Sign in a device"
      title="Sign in a device"
      submitLabel="Get a code"
      disabledReason={devices.length === 0 ? NO_DEVICE : undefined}
      canSubmit={device !== null}
      onReset={() => issue.reset()}
      onSubmit={async () => {
        if (!device) return;
        try {
          onIssued(
            await issue.mutateAsync({
              device_id: device,
              purpose,
              expires_in_secs: Number(secs),
            }),
          );
        } catch (e) {
          throw new Error(enrollErrorText(e), { cause: e });
        }
      }}
    >
      <Choice
        id="setup-device"
        label="Device"
        placeholder="Choose a device"
        value={device}
        options={deviceOptions(devices)}
        onChange={setDevice}
      />
      <Choice
        id="setup-purpose"
        label="For"
        value={purpose}
        options={purposeOptions}
        onChange={(v) => setPurpose(v ?? "proxy_setup")}
      />
      <Choice
        id="setup-secs"
        label="The code works for"
        value={secs}
        options={LIFETIMES.map((l) => ({ value: String(l.secs), label: l.label }))}
        onChange={(v) => setSecs(v ?? "300")}
      />
    </FormDialog>
  );
}

/** Uses a code from another screen to sign a device in. */
export function EnterCodeDialog({
  household,
  devices,
  open,
  onOpenChange,
}: {
  household: string;
  devices: NetworkOwnDevice[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const consume = useConsumeSetupGrant(household);
  const [code, setCode] = useState("");
  const [secret, setSecret] = useState("");
  const [device, setDevice] = useState<string | null>(null);
  const [purpose, setPurpose] = useState<NetworkSetupPurpose>("proxy_setup");
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Enter a code"
      submitLabel="Sign in"
      disabledReason={devices.length === 0 ? NO_DEVICE : undefined}
      canSubmit={Boolean(code.trim() && secret.trim() && device)}
      onReset={() => {
        setCode("");
        setSecret("");
        setDevice(null);
        consume.reset();
      }}
      onSubmit={async () => {
        if (!device) return;
        try {
          await consume.mutateAsync({
            grant_id: code.trim(),
            secret: secret.trim(),
            purpose,
            device_id: device,
          });
        } catch (e) {
          throw new Error(enrollErrorText(e), { cause: e });
        } finally {
          // A code works once, so it is never kept for a second try.
          setSecret("");
        }
      }}
    >
      <div className="space-y-2">
        <Label htmlFor="consume-grant">Code</Label>
        <Input
          id="consume-grant"
          value={code}
          onChange={(event) => setCode(event.target.value)}
          autoComplete="off"
          spellCheck={false}
        />
      </div>
      <div className="space-y-2">
        <Label htmlFor="consume-secret">Password</Label>
        <Input
          id="consume-secret"
          type="password"
          value={secret}
          onChange={(event) => setSecret(event.target.value)}
          autoComplete="off"
          spellCheck={false}
        />
      </div>
      <Choice
        id="consume-device"
        label="Device"
        placeholder="Choose a device"
        value={device}
        options={deviceOptions(devices)}
        onChange={setDevice}
      />
      <Choice
        id="consume-purpose"
        label="For"
        value={purpose}
        options={purposeOptions}
        onChange={(v) => setPurpose(v ?? "proxy_setup")}
      />
    </FormDialog>
  );
}
