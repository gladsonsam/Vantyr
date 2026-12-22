import { useState } from "react";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@vantyr/ui/components/input-group";
import { Switch } from "@/components/common/SettingsSwitch";
import { DisclosureRow } from "@/features/settings/components/DisclosureRow";
import { SettingsRow } from "@/features/settings/components/SettingsLayout";
import type { RecallSettings } from "@/api/types";

/** Bounds mirroring the CHECK constraints, so the form can't submit a 400. */
const LIMITS = {
  interval_ms: [1_000, 3_600_000],
  hot_interval_ms: [1_000, 3_600_000],
  jpeg_quality: [1, 100],
  dedup_hamming: [0, 64],
  keyframe_max_gap_ms: [10_000, 86_400_000],
} as const;

/** `max_dim` also allows 0, meaning "don't downscale". */
const MAX_DIM_RANGE = [320, 7680] as const;

type Range = readonly [number, number];

/** Seconds or minutes as typed, without float noise (1500 ms is "1.5", not "1.5000000001"). */
function units(raw: number, perUnit: number): string {
  return String(Number((raw / perUnit).toFixed(2)));
}

/**
 * Parses what was typed into the stored value, or `null` while it is not a usable value. Out-of-range
 * text is never clamped as it is typed (that turns "1" into 320 before "1920" can be typed); it is
 * reported, and the field returns to the last valid value when it loses focus.
 */
function parseTyped(
  text: string,
  perUnit: number,
  range: Range,
  extra: readonly number[],
): number | null {
  const trimmed = text.trim();
  if (!(perUnit === 1 ? /^\d+$/ : /^\d+(\.\d+)?$/).test(trimmed)) return null;
  const value = Math.round(Number(trimmed) * perUnit);
  if (extra.includes(value)) return value;
  return value >= range[0] && value <= range[1] ? value : null;
}

interface NumberRowProps {
  id: string;
  label: string;
  /** Stored value, in the stored unit. */
  value: number;
  /** Stored units per displayed unit (1000 for seconds shown from milliseconds). */
  perUnit: number;
  range: Range;
  /** Extra allowed values outside the range (0 = no downscale). */
  extra?: readonly number[];
  rangeText: string;
  suffix: string;
  onCommit: (value: number) => void;
  disabled: boolean;
  /** The format, where the box alone cannot say it. */
  hint?: string;
  /** The inherited value when it differs from `value`, already formatted. */
  differsFrom?: string;
}

function NumberRow({
  id,
  label,
  value,
  perUnit,
  range,
  extra = [],
  rangeText,
  suffix,
  onCommit,
  disabled,
  hint,
  differsFrom,
}: NumberRowProps) {
  const shown = units(value, perUnit);
  const [text, setText] = useState(shown);
  const [seen, setSeen] = useState(shown);
  // A value that changed from outside (load, reset, save) replaces whatever was typed.
  if (seen !== shown) {
    setSeen(shown);
    setText(shown);
  }
  const invalid = parseTyped(text, perUnit, range, extra) === null;
  const hintId = `${id}-hint`;
  const note = differsFrom ? `Default: ${differsFrom}` : hint;
  return (
    <SettingsRow
      htmlFor={id}
      label={label}
      description={
        invalid || note ? (
          <span id={hintId} className={invalid ? "text-destructive" : undefined}>
            {invalid ? `Enter ${rangeText}` : note}
          </span>
        ) : undefined
      }
    >
      <InputGroup className="w-full md:w-40">
        <InputGroupInput
          id={id}
          type="number"
          inputMode={perUnit === 1 ? "numeric" : "decimal"}
          step={perUnit === 1 ? 1 : "any"}
          disabled={disabled}
          value={text}
          aria-invalid={invalid}
          aria-describedby={invalid || note ? hintId : undefined}
          onChange={(event) => {
            setText(event.target.value);
            const next = parseTyped(event.target.value, perUnit, range, extra);
            if (next !== null) onCommit(next);
          }}
          onBlur={() => setText(shown)}
        />
        <InputGroupAddon align="inline-end">{suffix}</InputGroupAddon>
      </InputGroup>
    </SettingsRow>
  );
}

function SwitchRow({
  id,
  label,
  checked,
  onChange,
  disabled,
  differsFrom,
}: {
  id: string;
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled: boolean;
  differsFrom?: string;
}) {
  return (
    <SettingsRow
      layout="switch"
      htmlFor={id}
      label={label}
      description={differsFrom ? `Default: ${differsFrom}` : undefined}
    >
      <Switch
        id={id}
        checked={checked}
        onCheckedChange={onChange}
        disabled={disabled}
        aria-label={label}
      />
    </SettingsRow>
  );
}

interface RecallSettingsFieldsProps {
  value: RecallSettings;
  onChange: (patch: Partial<RecallSettings>) => void;
  disabled?: boolean;
  /** The inherited values: a field that differs from them says what the default is. */
  defaults?: RecallSettings;
}

const onOff = (enabled: boolean) => (enabled ? "on" : "off");

/**
 * The Recall capture tunables, as rows of a settings card.
 *
 * Shared by the fleet-default panel and the per-agent override so the two can't
 * drift in labelling, bounds or units. Every bound here matches the column's CHECK
 * constraint, so an out-of-range value is impossible to submit rather than being
 * rejected with a 400 after the fact. With recording off nothing else applies, so only the
 * switch shows; the tuning knobs sit under "More options".
 */
export function RecallSettingsFields({
  value,
  onChange,
  disabled = false,
  defaults,
}: RecallSettingsFieldsProps) {
  const differs = <K extends keyof RecallSettings>(
    key: K,
    format: (v: RecallSettings[K]) => string,
  ) => (defaults && defaults[key] !== value[key] ? format(defaults[key]) : undefined);
  const seconds = (ms: number) => `${units(ms, 1000)} sec`;

  return (
    <>
      <SwitchRow
        id="recall-enabled"
        label="Record screens"
        checked={value.enabled}
        onChange={(enabled) => onChange({ enabled })}
        disabled={disabled}
        differsFrom={differs("enabled", onOff)}
      />
      {value.enabled && (
        <>
          <NumberRow
            id="recall-interval"
            label="Capture every"
            value={value.interval_ms}
            perUnit={1000}
            range={LIMITS.interval_ms}
            rangeText="1 to 3600 seconds"
            suffix="sec"
            onCommit={(interval_ms) => onChange({ interval_ms })}
            disabled={disabled}
            differsFrom={differs("interval_ms", seconds)}
          />
          <NumberRow
            id="recall-hot-interval"
            label="While typing or clicking, every"
            value={value.hot_interval_ms}
            perUnit={1000}
            range={LIMITS.hot_interval_ms}
            rangeText="1 to 3600 seconds"
            suffix="sec"
            onCommit={(hot_interval_ms) => onChange({ hot_interval_ms })}
            disabled={disabled}
            differsFrom={differs("hot_interval_ms", seconds)}
          />
          <SwitchRow
            id="recall-ocr"
            label="Make text in screens searchable"
            checked={value.ocr}
            onChange={(ocr) => onChange({ ocr })}
            disabled={disabled}
            differsFrom={differs("ocr", onOff)}
          />
          <DisclosureRow label="More options">
            <NumberRow
              id="recall-quality"
              label="Image quality"
              value={value.jpeg_quality}
              perUnit={1}
              range={LIMITS.jpeg_quality}
              rangeText="a whole number from 1 to 100"
              suffix="of 100"
              onCommit={(jpeg_quality) => onChange({ jpeg_quality })}
              disabled={disabled}
              differsFrom={differs("jpeg_quality", String)}
            />
            <NumberRow
              id="recall-max-dim"
              label="Longest side"
              value={value.max_dim}
              perUnit={1}
              range={MAX_DIM_RANGE}
              extra={[0]}
              rangeText="0 for full size, or 320 to 7680"
              suffix="px"
              onCommit={(max_dim) => onChange({ max_dim })}
              disabled={disabled}
              hint="0 for full size"
              differsFrom={differs("max_dim", (px) => (px === 0 ? "full size" : `${px} px`))}
            />
            <NumberRow
              id="recall-dedup"
              label="Skip similar screens"
              value={value.dedup_hamming}
              perUnit={1}
              range={LIMITS.dedup_hamming}
              rangeText="a whole number from 0 to 64"
              suffix="of 64"
              onCommit={(dedup_hamming) => onChange({ dedup_hamming })}
              disabled={disabled}
              hint="Higher skips more, 0 only identical ones"
              differsFrom={differs("dedup_hamming", String)}
            />
            <NumberRow
              id="recall-keyframe-gap"
              label="Always keep one every"
              value={value.keyframe_max_gap_ms}
              perUnit={60_000}
              range={LIMITS.keyframe_max_gap_ms}
              rangeText="0.17 to 1440 minutes"
              suffix="min"
              onCommit={(keyframe_max_gap_ms) => onChange({ keyframe_max_gap_ms })}
              disabled={disabled}
              differsFrom={differs("keyframe_max_gap_ms", (ms) => `${units(ms, 60_000)} min`)}
            />
          </DisclosureRow>
        </>
      )}
    </>
  );
}
