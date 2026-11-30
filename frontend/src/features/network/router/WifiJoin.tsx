import { useEffect, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { Check, Copy, QrCode, X } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";
import { errorText } from "@/api/client";
import { routerPortal } from "@/api/endpoints/routerPortal";

export function WifiJoin({
  home,
  router,
  preparation,
  scopeRevision,
}: {
  home: string;
  router: string;
  preparation: string;
  scopeRevision: number;
}) {
  const [copied, setCopied] = useState(false);
  const [copyFailed, setCopyFailed] = useState(false);
  const { data, error, isPending, mutate, reset } = useMutation({
    mutationFn: () => routerPortal.join(home, router, preparation, scopeRevision),
    retry: false,
    gcTime: 0,
    onSuccess: () => {
      setCopied(false);
      setCopyFailed(false);
    },
  });
  useEffect(() => {
    if (!data) return;
    const timer = window.setTimeout(reset, data.clear_after_seconds * 1000);
    return () => window.clearTimeout(timer);
  }, [data, reset]);
  return (
    <div className="space-y-3 border-t border-border pt-4">
      {data ? (
        <>
          <div className="flex items-center justify-between gap-3">
            <p className="min-w-0 break-words font-medium">{data.ssid}</p>
            <Button variant="ghost" size="sm" onClick={reset}>
              <X className="size-4" aria-hidden="true" />
              Hide
            </Button>
          </div>
          <img
            src={`data:image/svg+xml;base64,${data.join_qr_svg_base64}`}
            alt={`Scan to join ${data.ssid}`}
            width={256}
            height={256}
            className="mx-auto h-auto w-64 max-w-full rounded-lg bg-white p-2"
          />
          <p className="text-center text-sm">Scan with your phone’s camera to join.</p>
          <Button
            variant="outline"
            onClick={() => {
              if (!navigator.clipboard) {
                setCopyFailed(true);
                return;
              }
              void navigator.clipboard.writeText(data.passphrase).then(
                () => {
                  setCopied(true);
                  setCopyFailed(false);
                },
                () => setCopyFailed(true),
              );
            }}
          >
            {copied ? (
              <Check className="size-4" aria-hidden="true" />
            ) : (
              <Copy className="size-4" aria-hidden="true" />
            )}
            {copied ? "Copied" : "Copy Wi-Fi password"}
          </Button>
          {copyFailed ? (
            <p role="alert" className="text-sm">
              Copying is unavailable. Scan the code instead.
            </p>
          ) : null}
        </>
      ) : (
        <Button variant="outline" disabled={isPending} onClick={() => mutate()}>
          {isPending ? <Spinner /> : <QrCode className="size-4" aria-hidden="true" />}
          Show join code
        </Button>
      )}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {errorText(error)}
        </p>
      ) : null}
    </div>
  );
}
