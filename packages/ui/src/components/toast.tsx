import { Toast as ToastPrimitive } from "@base-ui/react/toast";
import { CircleAlertIcon, CircleCheckIcon, InfoIcon, TriangleAlertIcon, XIcon } from "lucide-react";
import { Button } from "@vantyr/ui/components/button";
import { Spinner } from "@vantyr/ui/components/spinner";

const { createToastManager } = ToastPrimitive;

const TOAST_ICON: Record<string, React.ReactNode> = {
  success: <CircleCheckIcon className="text-success" aria-hidden="true" />,
  error: <CircleAlertIcon className="text-destructive" aria-hidden="true" />,
  warning: <TriangleAlertIcon className="text-warning" aria-hidden="true" />,
  info: <InfoIcon className="text-info" aria-hidden="true" />,
  loading: <Spinner className="text-muted-foreground" aria-hidden="true" role={undefined} />,
};

/** Hosts the toasts raised through `toastManager`, bottom right (full width on phones). */
function Toaster({
  children,
  ...props
}: Omit<ToastPrimitive.Provider.Props, "children"> & { children?: React.ReactNode }) {
  return (
    <ToastPrimitive.Provider {...props}>
      {children}
      <ToastPrimitive.Portal>
        <ToastPrimitive.Viewport
          data-slot="toast-viewport"
          className="fixed inset-x-4 bottom-4 z-[70] flex flex-col-reverse gap-2 outline-none sm:left-auto sm:w-96"
        >
          <ToastList />
        </ToastPrimitive.Viewport>
      </ToastPrimitive.Portal>
    </ToastPrimitive.Provider>
  );
}

function ToastList() {
  const { toasts } = ToastPrimitive.useToastManager();
  return toasts.map((toast) => (
    <ToastPrimitive.Root
      key={toast.id}
      toast={toast}
      data-slot="toast"
      className="rounded-xl border border-border bg-popover text-sm text-popover-foreground shadow-lg transition-[opacity,translate] duration-200 ease-out data-ending-style:opacity-0 data-limited:hidden data-starting-style:translate-y-3 data-starting-style:opacity-0"
    >
      <ToastPrimitive.Content className="flex items-start gap-3 py-3 pr-2 pl-4 [&>svg]:mt-0.5 [&>svg]:size-4 [&>svg]:shrink-0">
        {TOAST_ICON[toast.type ?? "info"]}
        <div className="min-w-0 flex-1">
          <ToastPrimitive.Title className="font-medium break-words" />
          <ToastPrimitive.Description className="mt-0.5 break-words text-muted-foreground" />
          <ToastPrimitive.Action
            className="mt-2.5"
            render={<Button variant="outline" size="sm" />}
          />
        </div>
        <ToastPrimitive.Close
          aria-label="Dismiss"
          render={<Button variant="ghost" size="icon-xs" className="text-muted-foreground" />}
        >
          <XIcon />
        </ToastPrimitive.Close>
      </ToastPrimitive.Content>
    </ToastPrimitive.Root>
  ));
}

export { Toaster, createToastManager };
