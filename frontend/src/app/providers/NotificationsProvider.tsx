import type { ReactNode } from "react";
import { Toaster } from "@vantyr/ui/components/toast";
import { toastManager } from "./notifications";

export function NotificationsProvider({ children }: { children: ReactNode }) {
  return (
    <Toaster toastManager={toastManager} limit={4}>
      {children}
    </Toaster>
  );
}
