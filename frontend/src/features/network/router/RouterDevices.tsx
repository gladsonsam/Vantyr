import { Link } from "react-router-dom";
import { ArrowRight, MonitorSmartphone } from "lucide-react";
import type { RouterClient } from "@/api/endpoints/routers";
import { Button } from "@vantyr/ui/components/button";
export function RouterDevices({ clients }: { home: string; clients: RouterClient[] }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border pt-4">
      <span className="flex items-center gap-2 text-sm">
        <MonitorSmartphone className="size-4 text-muted-foreground" aria-hidden="true" />
        {clients.length} devices
      </span>
      <Button variant="ghost" render={<Link to="/" />}>
        View devices
        <ArrowRight className="size-4" aria-hidden="true" />
      </Button>
    </div>
  );
}
