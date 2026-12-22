import { useEffect, useRef, type ComponentType, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { Label } from "@vantyr/ui/components/label";
import { HelpTip } from "@/components/common/HelpTip";
import { SectionCard } from "@/components/common/SectionCard";
import { scrollSelectedIntoView } from "@/lib/scrollSelectedIntoView";
import { cn } from "@/lib/utils";

/**
 * Arcane's settings design, in React: a settings area (section nav on the left, content on the right),
 * a titled section whose rows live in one outlined card, and rows with the label and description on
 * the left and the control on the right. Hover states are flat; there are no chips or glows.
 */

export interface SettingsNavItem {
  id: string;
  label: string;
  icon?: ComponentType<{ className?: string }>;
}

import { NAV_ITEM } from "./settingsNav";

/** Wide screens: nav left, content right. Narrow: nav on top, scrolling sideways. */
export function SettingsArea({
  nav,
  children,
  className,
}: {
  nav: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex flex-col gap-6 lg:flex-row lg:gap-10", className)}>
      <div className="lg:sticky lg:top-4 lg:w-56 lg:shrink-0 lg:self-start">{nav}</div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

/** Section nav built from links: a side list when wide, an underlined row when narrow. */
export function SettingsNavLinks({
  items,
  label,
  isActive,
  hrefFor,
}: {
  items: readonly (SettingsNavItem & { to: string })[];
  label: string;
  isActive?: (item: SettingsNavItem & { to: string }, pathname: string) => boolean;
  hrefFor?: (item: SettingsNavItem & { to: string }) => string;
}) {
  const { pathname } = useLocation();
  const active =
    [...items]
      .reverse()
      .find((item) =>
        isActive
          ? isActive(item, pathname)
          : pathname === item.to || pathname.startsWith(`${item.to}/`),
      )?.id ?? items[0]?.id;
  const ref = useRef<HTMLElement>(null);
  useEffect(() => scrollSelectedIntoView(ref.current), [active]);
  return (
    <nav
      ref={ref}
      aria-label={label}
      className="flex min-w-0 gap-1 overflow-x-auto [scrollbar-width:none] lg:flex-col lg:overflow-visible [&::-webkit-scrollbar]:hidden"
    >
      {items.map((item) => {
        const Icon = item.icon;
        const current = item.id === active;
        return (
          <Link
            key={item.id}
            to={hrefFor ? hrefFor(item) : item.to}
            aria-current={current ? "page" : undefined}
            className={cn(
              NAV_ITEM,
              "w-auto max-lg:rounded-none max-lg:border-b-2 max-lg:border-transparent max-lg:hover:bg-transparent max-lg:[&_svg]:hidden lg:w-full",
              current &&
                "max-lg:border-primary text-primary lg:bg-muted/60 lg:text-foreground [&_svg]:text-primary",
            )}
          >
            {Icon ? <Icon className="size-4 shrink-0" aria-hidden="true" /> : null}
            {item.label}
          </Link>
        );
      })}
    </nav>
  );
}

/** Title and actions at the top of a settings page. `description` is for facts, not explanations. */
export function SettingsPageHeader({
  title,
  description,
  actions,
  className,
}: {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex flex-wrap items-start justify-between gap-4", className)}>
      <div className="min-w-0 flex-1">
        <h2 className="text-xl font-semibold tracking-tight">{title}</h2>
        {description ? <p className="mt-1 text-sm text-muted-foreground">{description}</p> : null}
      </div>
      {actions ? <div className="flex shrink-0 items-center gap-2">{actions}</div> : null}
    </div>
  );
}

/** A section of settings: the shared card, with its rows divided by hairlines. */
export function SettingsSection({
  title,
  help,
  action,
  children,
  className,
  bodyClassName,
  id,
}: {
  title?: ReactNode;
  /** Only for what someone would otherwise get wrong. */
  help?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
  className?: string;
  bodyClassName?: string;
  id?: string;
}) {
  return (
    <SectionCard
      rows
      id={id}
      title={title}
      help={help}
      action={action}
      className={className}
      bodyClassName={bodyClassName}
    >
      {children}
    </SectionCard>
  );
}

/** Padding for free-form content inside a section card. */
export function SettingsCardBody({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return <div className={cn("space-y-6 px-5 py-4", className)}>{children}</div>;
}

/**
 * One setting: label and description on the left, the control on the right. `layout="switch"` keeps
 * the control on the same line at every width; the default stacks on narrow screens.
 */
export function SettingsRow({
  label,
  description,
  help,
  htmlFor,
  error,
  layout = "default",
  children,
  className,
  controlClassName,
}: {
  label: ReactNode;
  description?: ReactNode;
  /** Longer explanation shown on demand. */
  help?: ReactNode;
  htmlFor?: string;
  error?: ReactNode;
  layout?: "default" | "switch";
  children?: ReactNode;
  className?: string;
  controlClassName?: string;
}) {
  const helpLabel = typeof label === "string" ? `About ${label}` : undefined;
  return (
    <div className={cn("px-5 py-4", className)}>
      <div
        className={cn(
          "grid gap-x-8 gap-y-3",
          layout === "switch"
            ? "grid-cols-[minmax(0,1fr)_auto] items-center"
            : "md:grid-cols-[minmax(0,1fr)_minmax(0,22rem)] md:items-center",
        )}
      >
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-1.5">
            {htmlFor ? (
              <Label htmlFor={htmlFor} className="text-sm leading-snug font-semibold">
                {label}
              </Label>
            ) : (
              <div className="text-sm leading-snug font-semibold">{label}</div>
            )}
            {help ? <HelpTip label={helpLabel}>{help}</HelpTip> : null}
          </div>
          {description ? (
            <p className="mt-0.5 max-w-prose text-[0.8125rem] leading-5 text-muted-foreground">
              {description}
            </p>
          ) : null}
          {layout === "switch" && error ? (
            <p role="alert" className="mt-1.5 text-xs font-medium text-destructive">
              {error}
            </p>
          ) : null}
        </div>
        {children !== undefined ? (
          <div
            className={cn(
              "min-w-0",
              layout === "switch" ? "flex justify-end" : "md:flex md:justify-end",
              controlClassName,
            )}
          >
            {children}
          </div>
        ) : null}
      </div>
      {layout !== "switch" && error ? (
        <p role="alert" className="mt-1.5 text-xs font-medium text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}
