import type { Dispatch, SetStateAction } from "react";
import type { UseMutationResult } from "@tanstack/react-query";
import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { Link2, Unlink, Check, ArrowRight } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogTitle,
  DialogDescription,
} from "@vantyr/ui/components/dialog";
import { Button } from "@vantyr/ui/components/button";
import { postJsonRes, requestJson, csrfHeaders, errorText } from "@/api/client";
import { useNetworkAccess } from "@/features/network/access/useNetworkAccess";
import type { DeviceRow } from "../lib/deviceModel";
import { devicePresentation } from "../lib/deviceIcons";

const reviewSchema = z.object({
  review: z.string(),
  blockers: z.array(z.string()),
  devices: z.array(z.object({ id: z.uuid(), label: z.string(), canonical_key: z.string() })),
});
function addressLabel(key?: string): string {
  return key?.match(/^[0-9a-f]{12}$/i)
    ? (key.match(/.{2}/g) ?? []).join(":")
    : (key ?? "No current address");
}
type Review = z.infer<typeof reviewSchema>;
export function MergeDevices({ device, rows }: { device: DeviceRow; rows: DeviceRow[] }) {
  const access = useNetworkAccess();
  const home = access.state === "ready" ? access.household.id : "";
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const base = `/network/households/${home}/device-links`;
  const refresh = async () => {
    await qc.invalidateQueries({ queryKey: ["network", home] });
  };
  const mutation = useMutation({
    mutationFn: async (action: { kind: "review" | "merge" | "separate"; id: string }) => {
      if (action.kind === "separate") {
        await requestJson(`${base}/${action.id}`, { method: "DELETE", headers: csrfHeaders() });
        return null;
      }
      const response = await postJsonRes(`${base}${action.kind === "review" ? "/preview" : ""}`, {
        primary_device_id: device.deviceId,
        secondary_device_id: action.id,
        ...(action.kind === "merge" ? { review: review?.review } : {}),
      });
      return action.kind === "review" ? reviewSchema.parse(response) : null;
    },
    onSuccess: async (result, action) => {
      if (action.kind === "review") {
        setSelected(action.id);
        setReview(result);
      } else {
        setSelected(null);
        setReview(null);
        await refresh();
        if (action.kind === "merge") setOpen(false);
      }
    },
  });
  if (!home || !device.deviceId) return null;
  const candidates = rows.filter(
    (row) =>
      row.deviceId &&
      row.key !== device.key &&
      !row.members &&
      row.label.toLowerCase().includes(search.toLowerCase()),
  );
  return (
    <>
      <Button
        variant="ghost"
        size="sm"
        onClick={() => {
          mutation.reset();
          setReview(null);
          setSelected(null);
          setOpen(true);
        }}
      >
        <Link2 className="size-4" aria-hidden="true" />
        {device.members ? "Connections" : "Merge devices"}
      </Button>
      <Dialog
        open={open}
        onOpenChange={(value) => {
          if (!mutation.isPending) setOpen(value);
        }}
      >
        <DialogContent className="sm:max-w-lg">
          <DialogTitle>
            {review
              ? "Merge these devices?"
              : device.members
                ? "Device connections"
                : "Merge devices"}
          </DialogTitle>
          <DialogDescription>
            Wi-Fi and Ethernet on the same device? Keep one device with their activity together. You
            can separate them later.
          </DialogDescription>
          {device.members && !review ? (
            <ul className="divide-y rounded-lg border px-3">
              {device.members.map((member) => (
                <li key={member.id} className="flex items-center justify-between gap-3 py-3">
                  <div className="min-w-0">
                    <p className="truncate font-medium">{member.label}</p>
                    <p className="text-xs text-muted-foreground">
                      {member.address ?? addressLabel(member.canonicalKey)}
                      {member.id === device.deviceId ? " / Main device" : ""}
                    </p>
                  </div>
                  {member.id !== device.deviceId ? (
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={mutation.isPending}
                      onClick={() => mutation.mutate({ kind: "separate", id: member.id })}
                    >
                      <Unlink className="size-4" aria-hidden="true" />
                      Separate
                    </Button>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : null}
          {review ? (
            <MergeReview
              review={review}
              device={device}
              mutation={mutation}
              setReview={setReview}
              setSelected={setSelected}
              selected={selected}
            />
          ) : (
            <>
              <label className="space-y-1 text-sm">
                <span className="font-medium">Add another connection</span>
                <input
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  placeholder="Find your other device…"
                  className="h-10 w-full rounded-lg border bg-background px-3 outline-none focus-visible:ring-2 focus-visible:ring-ring"
                />
              </label>
              <ul className="max-h-64 overflow-y-auto divide-y">
                {candidates.map((row) => {
                  const Icon = devicePresentation(row.type, row.label).icon;
                  return (
                    <li key={row.key}>
                      <button
                        type="button"
                        disabled={mutation.isPending}
                        onClick={() => mutation.mutate({ kind: "review", id: row.deviceId! })}
                        className="flex w-full items-center gap-3 rounded-lg px-2 py-3 text-left hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
                      >
                        <Icon
                          className="size-5 shrink-0 text-muted-foreground"
                          aria-hidden="true"
                        />
                        <div className="min-w-0 flex-1">
                          <p className="truncate font-medium">{row.label}</p>
                          <p className="text-xs text-muted-foreground">
                            {row.router?.address ?? addressLabel(row.canonicalKey)}
                          </p>
                        </div>
                        <ArrowRight className="size-4 text-muted-foreground" aria-hidden="true" />
                      </button>
                    </li>
                  );
                })}
                {!candidates.length ? (
                  <li className="py-4 text-sm text-muted-foreground">No other devices found.</li>
                ) : null}
              </ul>
            </>
          )}
          {mutation.isError ? (
            <p role="alert" className="text-sm text-destructive">
              {errorText(mutation.error)}
            </p>
          ) : null}
        </DialogContent>
      </Dialog>
    </>
  );
}

function MergeReview({
  review,
  device,
  mutation,
  setReview,
  setSelected,
  selected,
}: {
  review: {
    review: string;
    blockers: string[];
    devices: { id: string; label: string; canonical_key: string }[];
  };
  device: DeviceRow;
  mutation: UseMutationResult<
    {
      review: string;
      blockers: string[];
      devices: { id: string; label: string; canonical_key: string }[];
    } | null,
    Error,
    { kind: "review" | "merge" | "separate"; id: string },
    unknown
  >;
  setReview: Dispatch<
    SetStateAction<{
      review: string;
      blockers: string[];
      devices: { id: string; label: string; canonical_key: string }[];
    } | null>
  >;
  setSelected: Dispatch<SetStateAction<string | null>>;
  selected: string | null;
}) {
  return (
    <>
      <ul className="space-y-2">
        {review.devices.map((item) => (
          <li key={item.id} className="rounded-lg border p-3">
            <p className="font-medium">
              {item.label}
              {item.id === device.deviceId ? " / Main device" : ""}
            </p>
            <p className="font-mono text-xs text-muted-foreground">
              {item.canonical_key.match(/^[0-9a-f]{12}$/i)
                ? item.canonical_key.match(/.{2}/g)?.join(":")
                : item.canonical_key}
            </p>
          </li>
        ))}
      </ul>
      <p className="text-xs text-muted-foreground">
        Keeps {device.label} as the name. Saved rules and sign-ins stay with their original
        connections.
      </p>
      {review.blockers.map((message) => (
        <p key={message} role="alert" className="text-sm text-destructive">
          {message}
        </p>
      ))}
      <div className="flex justify-end gap-2">
        <Button
          variant="ghost"
          disabled={mutation.isPending}
          onClick={() => {
            setReview(null);
            setSelected(null);
            mutation.reset();
          }}
        >
          Back
        </Button>
        <Button
          disabled={mutation.isPending || review.blockers.length > 0 || !selected}
          onClick={() => selected && mutation.mutate({ kind: "merge", id: selected })}
        >
          <Check className="size-4" aria-hidden="true" />
          {mutation.isPending ? "Merging…" : "Merge devices"}
        </Button>
      </div>
    </>
  );
}
