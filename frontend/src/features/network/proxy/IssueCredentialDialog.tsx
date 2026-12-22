import { useState, type FormEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { KeyRound } from "lucide-react";
import { errorText } from "@/api";
import { networkQueries } from "@/api/queries/network";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@vantyr/ui/components/dialog";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import type { IssuedProxyCredential } from "@/features/network/runtime/types";
import { useIssueProxyCredentialMutation } from "@/features/network/runtime/useRuntimeQueries";
import { EXPIRY_OPTIONS, suggestLabel } from "./proxyAccessLib";

const UNAVAILABLE = "Proxy sign-in isn’t available on this server.";

/** The proxy sign-in secret, shown exactly once. Only the explicit button closes it; the parent wipes it. */
function SecretDialog({
  issued,
  onClose,
}: {
  issued: IssuedProxyCredential | null;
  onClose: () => void;
}) {
  return (
    <Dialog open={issued !== null} onOpenChange={() => undefined}>
      <DialogContent showCloseButton={false} className="sm:max-w-lg">
        {issued ? (
          <>
            <DialogHeader>
              <DialogTitle>
                Password for {issued.credential.personLabel ?? "this person"}
              </DialogTitle>
              <DialogDescription className="text-warning">
                Copy it now. It won’t be shown again.
              </DialogDescription>
            </DialogHeader>
            <div
              data-testid="issued-proxy-secret"
              className="rounded-md bg-muted p-3 text-sm break-all select-all"
            >
              {issued.secret}
            </div>
            <DialogFooter>
              <CopyTextButton text={issued.secret} label="Copy" className="h-9" />
              <Button onClick={onClose}>Done</Button>
            </DialogFooter>
          </>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}

/**
 * Issue a proxy sign-in credential for a person on one personal device. The secret appears once
 * in its own dialog and is dropped from memory (including the mutation state) when that closes.
 */
export function IssueCredentialDialog({
  household,
  fixedDeviceId,
  triggerLabel = "Add sign-in",
  variant = "default",
}: {
  household: string;
  /** Locks the device (the device's own Proxy tab). */
  fixedDeviceId?: string;
  triggerLabel?: string;
  variant?: "default" | "outline";
}) {
  const issue = useIssueProxyCredentialMutation();
  const persons = useQuery(networkQueries.persons(household));
  const devices = useQuery(networkQueries.devices(household));
  const people = persons.data?.persons ?? [];
  // The server issues only for personal devices, so shared devices are not offered.
  const deviceList = (devices.data?.devices ?? []).filter((d) => !d.shared);

  const [open, setOpen] = useState(false);
  const [personId, setPersonId] = useState<string | null>(null);
  const [deviceId, setDeviceId] = useState<string | null>(fixedDeviceId ?? null);
  const [label, setLabel] = useState("");
  const [labelEdited, setLabelEdited] = useState(false);
  const [hours, setHours] = useState<number>(24);
  const [error, setError] = useState<string | null>(null);
  const [issued, setIssued] = useState<IssuedProxyCredential | null>(null);

  const realDevice = fixedDeviceId ?? deviceId;
  const personName = people.find((p) => p.id === personId)?.display_name;
  const deviceName = deviceList.find((d) => d.id === realDevice)?.label;

  const refreshLabel = (person: string | undefined, device: string | undefined) => {
    if (!labelEdited) setLabel(suggestLabel(person, device));
  };

  const reset = () => {
    setPersonId(null);
    setDeviceId(fixedDeviceId ?? null);
    setLabel("");
    setLabelEdited(false);
    setHours(24);
    setError(null);
    issue.reset();
  };

  const trimmed = label.trim();
  const problem = credentialFormProblem(personId, realDevice, trimmed);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (problem || !personId || issue.isPending) return;
    setError(null);
    try {
      const result = await issue.mutateAsync({
        personId,
        deviceId: realDevice,
        label: trimmed,
        expiresInHours: hours,
      });
      if (result.state === "unavailable") {
        setError(UNAVAILABLE);
        return;
      }
      setOpen(false);
      setIssued(result.data);
    } catch (e) {
      setError(errorText(e));
    }
  };

  const closeSecret = () => {
    setIssued(null);
    issue.reset();
    reset();
  };

  return (
    <>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (issue.isPending) return;
          setOpen(next);
          if (!next) reset();
        }}
      >
        <DialogTrigger render={<Button variant={variant} size="sm" />}>
          <KeyRound /> {triggerLabel}
        </DialogTrigger>
        <DialogContent className="sm:max-w-lg">
          <form onSubmit={(event) => void submit(event)} className="grid gap-4">
            <DialogHeader>
              <DialogTitle>Add a proxy sign-in</DialogTitle>
            </DialogHeader>
            <div className="space-y-2">
              <Label htmlFor="proxy-cred-person">Person</Label>
              <Select
                value={personId}
                onValueChange={(v) => {
                  const next = v as string | null;
                  setPersonId(next);
                  refreshLabel(people.find((p) => p.id === next)?.display_name, deviceName);
                }}
              >
                <SelectTrigger id="proxy-cred-person" className="w-full">
                  <SelectValue placeholder="Choose a person" />
                </SelectTrigger>
                <SelectContent>
                  {people.map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {p.display_name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <CredentialDeviceField
              realDevice={realDevice}
              fixedDeviceId={fixedDeviceId}
              setDeviceId={setDeviceId}
              refreshLabel={refreshLabel}
              personName={personName}
              deviceList={deviceList}
            />
            <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_10rem]">
              <div className="space-y-2">
                <Label htmlFor="proxy-cred-label">Name</Label>
                <Input
                  id="proxy-cred-label"
                  value={label}
                  maxLength={80}
                  onChange={(event) => {
                    setLabel(event.target.value);
                    setLabelEdited(true);
                  }}
                />
              </div>
              <div className="space-y-2">
                <Label htmlFor="proxy-cred-expiry">Expires after</Label>
                <Select value={String(hours)} onValueChange={(v) => setHours(Number(v))}>
                  <SelectTrigger id="proxy-cred-expiry" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {EXPIRY_OPTIONS.map((o) => (
                      <SelectItem key={o.hours} value={String(o.hours)}>
                        {o.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
            {error ? (
              <p role="alert" className="text-sm text-destructive">
                {error}
              </p>
            ) : problem && (personId !== null || labelEdited) ? (
              <p className="text-sm text-muted-foreground">{problem}</p>
            ) : null}
            <DialogFooter>
              <Button type="submit" disabled={problem !== null || issue.isPending}>
                {issue.isPending ? <Spinner /> : null}
                Add sign-in
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <SecretDialog issued={issued} onClose={closeSecret} />
    </>
  );
}

function CredentialDeviceField({
  realDevice,
  fixedDeviceId,
  setDeviceId,
  refreshLabel,
  personName,
  deviceList,
}: {
  realDevice: string | null;
  fixedDeviceId: string | undefined;
  setDeviceId: import("react").Dispatch<import("react").SetStateAction<string | null>>;
  refreshLabel: (person: string | undefined, device: string | undefined) => void;
  personName: string | undefined;
  deviceList: import("../../../api/types").NetworkDevice[];
}) {
  return (
    <div className="space-y-2">
      <Label htmlFor="proxy-cred-device">Device</Label>
      <Select
        value={realDevice ?? ""}
        disabled={fixedDeviceId !== undefined}
        onValueChange={(v) => {
          const next = (v as string | null) ?? null;
          setDeviceId(next);
          refreshLabel(personName, deviceList.find((d) => d.id === next)?.label);
        }}
      >
        <SelectTrigger id="proxy-cred-device" className="w-full">
          <SelectValue placeholder="Choose a device" />
        </SelectTrigger>
        <SelectContent>
          {deviceList.map((d) => (
            <SelectItem key={d.id} value={d.id}>
              {d.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

function credentialFormProblem(
  personId: string | null,
  realDevice: string | null,
  trimmed: string,
) {
  return !personId
    ? "Choose who it is for."
    : !realDevice
      ? "Choose the device it signs in on."
      : !trimmed
        ? "Give it a name."
        : null;
}
