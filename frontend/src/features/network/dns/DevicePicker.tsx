import type { DeviceOption } from "./deviceOptions";
import { Choice } from "./SettingRow";

export function DevicePicker({
  options,
  value,
  disabled,
  onChange,
}: {
  options: DeviceOption[];
  value: string;
  disabled: boolean;
  onChange: (id: string) => void;
}) {
  return (
    <Choice
      label="Device"
      className="w-56"
      value={value}
      disabled={disabled}
      onChange={onChange}
      options={options.map(({ id, label }) => ({ value: id, label }))}
    />
  );
}
