import { createToastManager } from "@vantyr/ui/components/toast";

export const toastManager = createToastManager();

export type NotificationType = "success" | "error" | "warning" | "info" | "loading";

export interface NotificationOptions {
  /** Raising a toast with the id of one on screen replaces it in place. */
  id?: string;
  /** One button inside the toast, for the thing to do next. */
  action?: { label: string; onClick: () => void };
  /** Milliseconds on screen; `0` stays until dismissed or replaced. */
  timeout?: number;
}

/** Long enough to read an error; anything in progress stays until it is replaced. */
const TIMEOUT: Record<NotificationType, number> = {
  success: 5000,
  info: 5000,
  warning: 8000,
  error: 10_000,
  loading: 0,
};

function raise(type: NotificationType) {
  return (title: string, description?: string, options: NotificationOptions = {}) => {
    const { id, action, timeout = TIMEOUT[type] } = options;
    return toastManager.add({
      id,
      type,
      title,
      description,
      timeout,
      priority: type === "error" ? "high" : "low",
      actionProps: action && {
        children: action.label,
        onClick: () => {
          action.onClick();
          if (id) toastManager.close(id);
        },
      },
    });
  };
}

/** Toasts, from anywhere: `notify.success("Saved")`. */
export const notify = {
  success: raise("success"),
  error: raise("error"),
  warning: raise("warning"),
  info: raise("info"),
  loading: raise("loading"),
  dismiss: (id: string) => toastManager.close(id),
};
