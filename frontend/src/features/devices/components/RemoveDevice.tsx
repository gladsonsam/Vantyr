import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Trash2, Undo2 } from "lucide-react";
import { z } from "zod";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogTitle,
  DialogDescription,
} from "@vantyr/ui/components/dialog";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogCancel,
  AlertDialogAction,
} from "@vantyr/ui/components/alert-dialog";
import { get, postJsonRes, errorText } from "@/api/client";
import { useCanRemoveDevice, useRemovalHome } from "../hooks/useDeviceCapabilities";
import type { DeviceRow } from "../lib/deviceModel";
/** Removes a device from the list (its history stays). Agents are removed from their Settings. Mount it while open. */
export function RemoveDeviceDialog({
  device,
  open,
  onOpenChange,
}: {
  device: DeviceRow;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const home = useRemovalHome();
  const qc = useQueryClient();
  const mutation = useMutation({
    mutationFn: () =>
      postJsonRes(`/network/households/${home}/devices/${device.deviceId}/remove`, {}),
    onSuccess: async () => {
      onOpenChange(false);
      await qc.invalidateQueries({ queryKey: ["network", home] });
    },
  });
  if (!home || !device.deviceId || device.agentId) return null;
  return (
    <AlertDialog
      open={open}
      onOpenChange={(value) => {
        if (!mutation.isPending) onOpenChange(value);
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Remove {device.label}?</AlertDialogTitle>
          <AlertDialogDescription>
            Removes it from your device list and keeps its history. It won’t disconnect or block it.
            {device.members
              ? ` This includes its ${device.members.length} linked connections.`
              : ""}
          </AlertDialogDescription>
        </AlertDialogHeader>
        {mutation.isError ? (
          <p role="alert" className="text-sm text-destructive">
            {errorText(mutation.error)}
          </p>
        ) : null}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={mutation.isPending}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={mutation.isPending}
            onClick={(event) => {
              event.preventDefault();
              mutation.mutate();
            }}
          >
            {mutation.isPending ? "Removing…" : "Remove device"}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** The trash button on a device card: opens the same confirmation as the device page's menu. */
export function RemoveDevice({
  device,
  compact = false,
}: {
  device: DeviceRow;
  compact?: boolean;
}) {
  const canRemove = useCanRemoveDevice(device);
  const [open, setOpen] = useState(false);
  if (!canRemove) return null;
  return (
    <>
      <Button
        variant="ghost"
        size={compact ? "icon-sm" : "sm"}
        title="Remove device"
        aria-label={`Remove ${device.label}`}
        className="text-muted-foreground hover:text-destructive"
        onClick={() => setOpen(true)}
      >
        <Trash2 className="size-4" aria-hidden="true" />
        {compact ? null : "Remove device"}
      </Button>
      {open ? <RemoveDeviceDialog device={device} open onOpenChange={setOpen} /> : null}
    </>
  );
}
const removedSchema = z.object({
  devices: z.array(z.object({ id: z.uuid(), label: z.string(), canonical_key: z.string() })),
  has_more: z.boolean(),
});
export function RemovedDevices() {
  const home = useRemovalHome();
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(0);
  const query = useQuery({
    queryKey: ["network", home, "removed-devices", page],
    queryFn: async () =>
      removedSchema.parse(
        await get(`/network/households/${home}/removed-devices?offset=${page * 100}`),
      ),
    enabled: open && !!home,
    retry: false,
  });
  const restore = useMutation({
    mutationFn: (id: string) =>
      postJsonRes(`/network/households/${home}/devices/${id}/restore`, {}),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });
  if (!home) return null;
  return (
    <>
      <Button
        variant="ghost"
        size="icon"
        aria-label="Removed devices"
        title="Removed devices: restore a device you removed"
        className="text-muted-foreground"
        onClick={() => {
          setPage(0);
          restore.reset();
          setOpen(true);
        }}
      >
        <Trash2 className="size-4" />
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogTitle>Removed devices</DialogTitle>
          <DialogDescription>Restore a device to show it again.</DialogDescription>
          {query.isPending ? (
            <p className="text-sm text-muted-foreground">Loading…</p>
          ) : query.isError ? (
            <p role="alert">{errorText(query.error)}</p>
          ) : (
            <ul className="max-h-80 divide-y overflow-y-auto">
              {query.data.devices.map((device) => (
                <li key={device.id} className="flex items-center justify-between gap-3 py-3">
                  <span className="min-w-0 truncate font-medium">{device.label}</span>
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={restore.isPending}
                    onClick={() => restore.mutate(device.id)}
                  >
                    <Undo2 className="size-4" aria-hidden="true" />
                    Restore
                  </Button>
                </li>
              ))}
              {!query.data.devices.length ? (
                <li className="py-5 text-sm text-muted-foreground">No removed devices.</li>
              ) : null}
            </ul>
          )}
          {restore.isError ? (
            <p role="alert" className="text-sm text-destructive">
              {errorText(restore.error)}
            </p>
          ) : null}
          {page > 0 || query.data?.has_more ? (
            <div className="flex justify-between">
              <Button
                variant="ghost"
                disabled={!page || query.isFetching}
                onClick={() => setPage(page - 1)}
              >
                Previous
              </Button>
              <Button
                variant="ghost"
                disabled={!query.data?.has_more || query.isFetching}
                onClick={() => setPage(page + 1)}
              >
                Next
              </Button>
            </div>
          ) : null}
        </DialogContent>
      </Dialog>
    </>
  );
}
