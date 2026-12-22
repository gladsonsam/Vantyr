import { useId, type ReactNode } from "react";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import { SettingsRow } from "./SettingsLayout";

/** One retention limit: a name and a box of days, whose empty state says what empty means. */
export function DaysRow({
  label,
  value,
  placeholder,
  error,
  disabled,
  onChange,
  action,
}: {
  label: string;
  value: string;
  placeholder: string;
  error: string | null;
  disabled: boolean;
  onChange: (value: string) => void;
  action?: ReactNode;
}) {
  const id = useId();
  const errorId = `${id}-error`;
  const text = value.trim();
  return (
    <SettingsRow
      htmlFor={id}
      label={label}
      description={
        error ? (
          <span id={errorId} role="alert" className="text-destructive">
            {error}
          </span>
        ) : undefined
      }
    >
      <div className="flex w-full items-center justify-end gap-2">
        {action}
        <InputGroup className="w-full md:w-48">
          <InputGroupInput
            id={id}
            inputMode="numeric"
            value={value}
            placeholder={placeholder}
            disabled={disabled}
            aria-invalid={Boolean(error)}
            aria-describedby={error ? errorId : undefined}
            onChange={(event) => onChange(event.target.value)}
          />
          {text ? (
            <InputGroupAddon align="inline-end">
              {text === "0" ? "forever" : "days"}
            </InputGroupAddon>
          ) : null}
        </InputGroup>
      </div>
    </SettingsRow>
  );
}
