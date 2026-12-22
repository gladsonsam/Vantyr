import { Download } from "lucide-react";
import type { NetworkGatewayKind } from "@/api/types";
import { Button } from "@vantyr/ui/components/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@vantyr/ui/components/dialog";
import { CopyTextButton } from "@/components/common/CopyTextButton";
import { HelpTip } from "@/components/common/HelpTip";
import { TimeAgo } from "@/features/network/components/TimeAgo";

/** What the one-time response held, plus what was asked for. Lives in memory only. */
export interface IssuedToken {
  token: string;
  expiresAt: string;
  commands: string[];
  gatewayLabel: string;
  gatewayKind?: NetworkGatewayKind;
}

function download(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

/**
 * The worker token, shown exactly once. It can only be dismissed with the explicit button (not by
 * Escape or a click outside), and the parent drops it from state on close.
 */
export function IssuedTokenDialog({
  issued,
  onClose,
}: {
  issued: IssuedToken | null;
  onClose: () => void;
}) {
  const slug = (issued?.gatewayLabel ?? "gateway").toLowerCase().replace(/[^a-z0-9]+/g, "-");
  return (
    <Dialog open={issued !== null} onOpenChange={() => undefined}>
      <DialogContent showCloseButton={false} className="sm:max-w-lg">
        {issued ? (
          <>
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                Token for {issued.gatewayLabel}
                {issued.gatewayKind === "dns" ? (
                  <HelpTip label="Where the token goes">
                    Save it in a file only the gateway can read (mode 0600). To manage DNS from
                    here, start the gateway with --dns-management; its query log needs --dns-events
                    FILE.
                  </HelpTip>
                ) : null}
              </DialogTitle>
              <DialogDescription className="text-warning">
                Copy it now, it won’t be shown again. It expires <TimeAgo iso={issued.expiresAt} />.
              </DialogDescription>
            </DialogHeader>
            <div
              data-testid="issued-token"
              className="rounded-xl border border-border/70 bg-card/40 p-3 tabular-nums text-xs break-all select-all"
            >
              {issued.token}
            </div>
            <div className="flex flex-wrap gap-2">
              <CopyTextButton text={issued.token} label="Copy token" />
              <Button
                variant="outline"
                size="sm"
                onClick={() => download(`${slug}.env`, `VANTYR_GATEWAY_TOKEN=${issued.token}\n`)}
              >
                <Download /> Download .env
              </Button>
              <Button
                variant="outline"
                size="sm"
                onClick={() => download(`${slug}-token.txt`, `${issued.token}\n`)}
              >
                <Download /> Download .txt
              </Button>
            </div>
            <DialogFooter>
              <Button onClick={onClose}>I have saved it</Button>
            </DialogFooter>
          </>
        ) : null}
      </DialogContent>
    </Dialog>
  );
}
