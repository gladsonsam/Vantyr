import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Undo2 } from "lucide-react";
import { z } from "zod";
import { Button } from "@vantyr/ui/components/button";
import { Dialog, DialogContent, DialogTitle } from "@vantyr/ui/components/dialog";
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
import { useRemovalHome } from "../hooks/useDeviceCapabilities";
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
          <AlertDialogDescription>Its history is kept.</AlertDialogDescription>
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

const removedSchema = z.object({
  devices: z.array(z.object({ id: z.uuid(), label: z.string(), canonical_key: z.string() })),
  has_more: z.boolean(),
});
/** Devices taken off the list, each with a way back. Mount it while open. */
export function RemovedDevicesDialog({ onClose }: { onClose: () => void }) {
  const home = useRemovalHome();
  const qc = useQueryClient();
  const [page, setPage] = useState(0);
  const query = useQuery({
    queryKey: ["network", home, "removed-devices", page],
    queryFn: async () =>
      removedSchema.parse(
        await get(`/network/households/${home}/removed-devices?offset=${page * 100}`),
      ),
    enabled: !!home,
    retry: false,
  });
  const restore = useMutation({
    mutationFn: (id: string) =>
      postJsonRes(`/network/households/${home}/devices/${id}/restore`, {}),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["network", home] }),
  });
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogTitle>Removed devices</DialogTitle>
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
              <li className="py-5 text-sm text-muted-foreground">No removed devices</li>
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
  );
}
