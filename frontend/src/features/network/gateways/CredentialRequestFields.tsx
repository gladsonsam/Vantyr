import { Checkbox } from "@vantyr/ui/components/checkbox";
import { Input } from "@vantyr/ui/components/input";
import { Label } from "@vantyr/ui/components/label";
import type { NetworkGatewayKind } from "@/api/types";
import type { CredentialRequestValues } from "./credentialRequest";
import { COMMAND_LABEL } from "./gatewayStatusLib";

type Permission = "readPolicy" | "readDnsManagement" | "reportDnsStatus" | "reportDnsEvents";

const PERMISSIONS: { key: Permission; label: string; dnsOnly: boolean }[] = [
  { key: "readPolicy", label: COMMAND_LABEL.read_policy, dnsOnly: false },
  { key: "readDnsManagement", label: COMMAND_LABEL.read_dns_management, dnsOnly: true },
  { key: "reportDnsStatus", label: COMMAND_LABEL.report_dns_status, dnsOnly: true },
  { key: "reportDnsEvents", label: COMMAND_LABEL.report_dns_events, dnsOnly: true },
];

/** Expiry and what a worker token may do. Checking in is always allowed, so it isn't listed. */
export function CredentialRequestFields({
  values,
  onChange,
  idPrefix,
  kind = "dns",
}: {
  values: CredentialRequestValues;
  onChange: (values: CredentialRequestValues) => void;
  idPrefix: string;
  kind?: NetworkGatewayKind;
}) {
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <div className="space-y-2">
        <Label htmlFor={`${idPrefix}-hours`}>Expires after (hours)</Label>
        <Input
          id={`${idPrefix}-hours`}
          type="number"
          min={1}
          max={720}
          inputMode="numeric"
          value={values.hours}
          onChange={(event) => onChange({ ...values, hours: event.target.value })}
        />
      </div>
      <fieldset className="space-y-2">
        <legend className="mb-2 text-sm leading-none font-medium">Allowed to</legend>
        {PERMISSIONS.filter((item) => kind === "dns" || !item.dnsOnly).map((item) => (
          <div key={item.key} className="flex items-center gap-2 text-sm">
            <Checkbox
              id={`${idPrefix}-${item.key}`}
              checked={values[item.key]}
              onCheckedChange={(checked) => onChange({ ...values, [item.key]: checked === true })}
            />
            <Label htmlFor={`${idPrefix}-${item.key}`} className="font-normal">
              {item.label}
            </Label>
          </div>
        ))}
      </fieldset>
    </div>
  );
}
