import * as React from "react";
import { CircleAlertIcon, TriangleAlertIcon } from "lucide-react";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@vantyr/ui/lib/utils";

const alertVariants = cva(
  "group/alert relative grid w-full gap-y-0.5 rounded-lg border px-3.5 py-2.5 text-left text-sm text-foreground has-data-[slot=alert-action]:pr-18 has-[>svg]:grid-cols-[auto_minmax(0,1fr)] has-[>svg]:gap-x-3 [&:has(>svg)>*:not(svg)]:col-start-2 [&>svg]:row-start-1 [&>svg]:h-5 [&>svg]:w-4 [&>svg]:self-start not-has-data-[slot=alert-title]:has-[button]:items-center not-has-data-[slot=alert-title]:has-[button]:[&>svg]:self-center",
  {
    variants: {
      variant: {
        default: "bg-card [&>svg]:text-muted-foreground",
        warning: "border-warning/30 bg-warning/5 [&>svg]:text-warning",
        destructive: "border-destructive/30 bg-destructive/5 [&>svg]:text-destructive",
      },
    },
    defaultVariants: {
      variant: "default",
    },
  },
);

/** Problems always carry an icon; the text stays readable instead of being coloured too. */
const VARIANT_ICON = {
  default: null,
  warning: <TriangleAlertIcon aria-hidden="true" />,
  destructive: <CircleAlertIcon aria-hidden="true" />,
};

function Alert({
  className,
  variant,
  icon,
  children,
  ...props
}: React.ComponentProps<"div"> &
  VariantProps<typeof alertVariants> & {
    /** Replaces the variant's own icon. */
    icon?: React.ReactNode;
  }) {
  return (
    <div
      data-slot="alert"
      role="alert"
      className={cn(alertVariants({ variant }), className)}
      {...props}
    >
      {icon ?? VARIANT_ICON[variant ?? "default"]}
      {children}
    </div>
  );
}

function AlertTitle({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="alert-title"
      className={cn(
        "font-medium [&_a]:underline [&_a]:underline-offset-3 [&_a]:hover:text-foreground",
        className,
      )}
      {...props}
    />
  );
}

function AlertDescription({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="alert-description"
      className={cn(
        "min-w-0 text-sm text-pretty break-words text-foreground group-has-data-[slot=alert-title]/alert:text-muted-foreground [&_a]:underline [&_a]:underline-offset-3 [&_a]:hover:text-foreground [&_p:not(:last-child)]:mb-4",
        className,
      )}
      {...props}
    />
  );
}

function AlertAction({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div data-slot="alert-action" className={cn("absolute top-2 right-2", className)} {...props} />
  );
}

export { Alert, AlertTitle, AlertDescription, AlertAction };
