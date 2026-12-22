import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { ArrowLeft, ChevronRight } from "lucide-react";
import { Input } from "@vantyr/ui/components/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@vantyr/ui/components/select";
import { Textarea } from "@vantyr/ui/components/textarea";
import { SectionEmpty } from "@/components/common/SectionCard";
import { Switch } from "@/components/common/SettingsSwitch";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import { cn } from "@/lib/utils";

/** A label on the left and its control on the right. */
export function SettingRow({
  label,
  help,
  error,
  children,
}: {
  label: ReactNode;
  help?: ReactNode;
  error?: ReactNode;
  children: ReactNode;
}) {
  return (
    <SettingsRow label={label} help={help} error={error} controlClassName="md:justify-end">
      {children}
    </SettingsRow>
  );
}

/** One on/off setting. `name` is for screen readers when the visible label is not plain text. */
export function SwitchRow({
  label,
  name,
  help,
  checked,
  disabled,
  onChange,
}: {
  label: ReactNode;
  name?: string;
  help?: ReactNode;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <SettingsRow label={label} help={help} layout="switch">
      <Switch
        aria-label={name ?? (typeof label === "string" ? label : undefined)}
        checked={checked}
        disabled={disabled}
        onCheckedChange={onChange}
      />
    </SettingsRow>
  );
}

/** A small labelled choice between a few named options. */
export function Choice<T extends string>({
  id,
  label,
  value,
  options,
  disabled,
  onChange,
  className,
}: {
  id?: string;
  label: string;
  value: T;
  options: readonly { value: T; label: string }[];
  disabled?: boolean;
  onChange: (value: T) => void;
  className?: string;
}) {
  return (
    <Select
      value={value}
      disabled={disabled}
      onValueChange={(next) => {
        if (next !== null) onChange(next as T);
      }}
    >
      <SelectTrigger id={id} aria-label={label} className={cn("w-full", className)}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((option) => (
          <SelectItem key={option.value} value={option.value}>
            {option.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

/** A list typed one entry per line. Blank lines stay while typing; `cleanLines` drops them on save. */
export function LinesRow({
  label,
  help,
  placeholder,
  value,
  error,
  disabled,
  onChange,
}: {
  label: string;
  help?: ReactNode;
  placeholder: string;
  value: readonly string[];
  error?: string | null;
  disabled?: boolean;
  onChange: (next: string[]) => void;
}) {
  return (
    <SettingRow label={label} help={help} error={error}>
      <Textarea
        aria-label={label}
        aria-invalid={error ? true : undefined}
        disabled={disabled}
        placeholder={placeholder}
        value={value.join("\n")}
        onChange={(e) => onChange(e.target.value === "" ? [] : e.target.value.split("\n"))}
      />
    </SettingRow>
  );
}

/** A number as typed, with its unit beside it. */
export function NumberInput({
  label,
  value,
  unit,
  placeholder,
  error,
  invalid = Boolean(error),
  disabled,
  onChange,
}: {
  label: string;
  value: string;
  unit?: string;
  placeholder?: string;
  error?: string | null;
  /** Marks the field when its message is shown elsewhere. */
  invalid?: boolean;
  disabled?: boolean;
  onChange: (next: string) => void;
}) {
  return (
    <div className="space-y-1">
      <div className="flex items-center gap-2">
        <Input
          aria-label={label}
          aria-invalid={invalid || undefined}
          inputMode="numeric"
          className="w-28 text-right tabular-nums"
          value={value}
          placeholder={placeholder}
          disabled={disabled}
          onChange={(e) => onChange(e.target.value)}
        />
        {unit ? <span className="text-sm text-muted-foreground">{unit}</span> : null}
      </div>
      {error ? (
        <p role="alert" className="max-w-56 text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}

/** Rarely used rows of a card, folded away under one row. */
export function MoreRows({ title, children }: { title: string; children: ReactNode }) {
  return (
    <details className="group">
      <summary className="flex cursor-pointer list-none items-center justify-between gap-3 px-5 py-4 text-sm font-semibold outline-none hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset [&::-webkit-details-marker]:hidden">
        {title}
        <ChevronRight
          className="size-4 shrink-0 text-muted-foreground transition-transform group-open:rotate-90"
          aria-hidden="true"
        />
      </summary>
      <div className="divide-y divide-border/50 border-t border-border/50">{children}</div>
    </details>
  );
}

/** A row that opens another page, with what is there now on the right. */
export function LinkRow({
  to,
  label,
  children,
}: {
  to: string;
  label: string;
  children?: ReactNode;
}) {
  return (
    <Link
      to={to}
      className="flex items-center gap-3 px-5 py-4 text-sm outline-none hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:ring-inset"
    >
      <span className="flex-1 font-semibold">{label}</span>
      {children}
      <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
    </Link>
  );
}

/** The way back from a page that has no tab of its own. */
export function BackLink({ to, children }: { to: string; children: ReactNode }) {
  return (
    <Link
      to={to}
      className="inline-flex items-center gap-1.5 rounded-sm text-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
    >
      <ArrowLeft className="size-4" aria-hidden="true" /> {children}
    </Link>
  );
}

/** Settings that are still in the gateway's own configuration file, with the button that takes over. */
export function GatewayOwnedCard({ title, action }: { title: string; action: ReactNode }) {
  return (
    <SettingsSection title={title} action={action}>
      <SectionEmpty>Using the gateway’s own settings</SectionEmpty>
    </SettingsSection>
  );
}
