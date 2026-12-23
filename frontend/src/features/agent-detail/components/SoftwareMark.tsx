import { Package } from "lucide-react";
import { AppIcon } from "@/components/common/AppIcon";
import { ServiceIcon } from "@/features/devices/components/ServiceIcon";
import { serviceIcon } from "@/features/devices/lib/serviceIcons";
import { programOf, type SoftwareItem } from "@/features/agent-detail/lib/softwareList";

/** The program's own icon from the device, else its brand's, else its first letter. */
export function SoftwareMark({ agentId, item }: { agentId: string; item: SoftwareItem }) {
  return (
    <span
      className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-muted/50 text-muted-foreground"
      aria-hidden="true"
    >
      {item.part ? (
        <Package className="size-5" />
      ) : (
        <AppIcon
          agentId={agentId}
          exeName={programOf(item.title)}
          size={24}
          fallback={
            serviceIcon(item.title) ? (
              <ServiceIcon name={item.title} />
            ) : (
              <span className="text-[15px] font-semibold">
                {item.title.charAt(0).toUpperCase()}
              </span>
            )
          }
        />
      )}
    </span>
  );
}
