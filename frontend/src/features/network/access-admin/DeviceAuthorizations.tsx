import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { errorText } from "@/api";
import { networkQueries, useAuthorizeDevice, useDeviceAuthorizations } from "@/api/queries/network";
import { Button } from "@vantyr/ui/components/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Spinner } from "@vantyr/ui/components/spinner";
import { humanizeName } from "@/features/logs/auditActions";
import { TimeAgo } from "@/features/network/components/TimeAgo";

/** The home's devices one person may set up without adding them first. */
export function DeviceAuthorizations({
  household,
  binding,
  active,
}: {
  household: string;
  binding: string;
  active: boolean;
}) {
  const list = useDeviceAuthorizations(household, binding);
  const devices = useQuery(networkQueries.devices(household));

  const deviceRows = devices.data?.devices ?? [];
  const label = (id: string) => deviceRows.find((d) => d.id === id)?.label ?? "Removed device";
  const rows = list.data?.pages.flatMap((p) => p.enrollments) ?? [];

  return (
    <div className="space-y-3 pb-2 pl-7 text-sm">
      {list.isPending ? <p className="text-muted-foreground">Loading…</p> : null}
      {list.isError ? (
        <p role="alert" className="text-destructive">
          {errorText(list.error)}
        </p>
      ) : null}
      {list.isSuccess && rows.length === 0 ? (
        <p className="text-muted-foreground">No devices yet</p>
      ) : null}
      {rows.length > 0 ? (
        <ul className="space-y-2">
          {rows.map((row) => (
            <li key={row.id} className="flex items-center gap-4">
              <span className="min-w-0 flex-1 truncate">{label(row.device_id)}</span>
              <span
                className={row.status === "enrolled" ? "text-success" : "text-muted-foreground"}
              >
                {row.status === "enrolled" ? "Ready" : humanizeName(row.status)}
              </span>
              <span className="w-20 text-right text-muted-foreground">
                <TimeAgo iso={row.created_at} />
              </span>
            </li>
          ))}
        </ul>
      ) : null}
      {list.hasNextPage ? (
        <Button
          variant="outline"
          size="sm"
          disabled={list.isFetchingNextPage}
          onClick={() => void list.fetchNextPage()}
        >
          {list.isFetchingNextPage ? <Spinner /> : null} Load more
        </Button>
      ) : null}
      {active ? <AllowDevice household={household} binding={binding} devices={deviceRows} /> : null}
    </div>
  );
}

function AllowDevice({
  household,
  binding,
  devices,
}: {
  household: string;
  binding: string;
  devices: { id: string; label: string }[];
}) {
  const authorize = useAuthorizeDevice(household, binding);
  const [device, setDevice] = useState<string | null>(null);
  return (
    <>
      <div className="flex flex-wrap items-center gap-2">
        <Select value={device} onValueChange={(v) => setDevice(v as string | null)}>
          <SelectTrigger className="w-64" aria-label="Device to allow">
            <SelectValue placeholder="Choose a device" />
          </SelectTrigger>
          <SelectContent>
            {devices.map((d) => (
              <SelectItem key={d.id} value={d.id}>
                {d.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button
          variant="outline"
          disabled={!device || authorize.isPending}
          onClick={() => device && authorize.mutate(device, { onSuccess: () => setDevice(null) })}
        >
          {authorize.isPending ? <Spinner /> : null} Allow
        </Button>
      </div>
      {authorize.isError ? (
        <p role="alert" className="text-destructive">
          {errorText(authorize.error)}
        </p>
      ) : null}
    </>
  );
}
