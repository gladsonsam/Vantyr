import { Monitor, Moon, Sun, type LucideIcon } from "lucide-react";
import { SegmentToggle } from "@/components/common/SegmentToggle";
import { SectionCard } from "@/components/common/SectionCard";
import { SettingsRow } from "./components/SettingsLayout";
import type { ThemeMode } from "@/hooks/useTheme";

const THEME_OPTIONS: { label: string; value: ThemeMode; icon: LucideIcon }[] = [
  { label: "System", value: "system", icon: Monitor },
  { label: "Light", value: "light", icon: Sun },
  { label: "Dark", value: "dark", icon: Moon },
];

/** Your own theme, remembered in this browser only. */
export function AppearanceSettings({
  themeMode,
  onThemeChange,
}: {
  themeMode: ThemeMode;
  onThemeChange: (mode: ThemeMode) => void;
}) {
  return (
    <SectionCard rows label="Appearance">
      <SettingsRow label="Theme">
        <SegmentToggle
          label="Theme"
          value={themeMode}
          onChange={onThemeChange}
          className="w-fit"
          options={THEME_OPTIONS.map(({ label, value, icon: Icon }) => ({
            value,
            label: (
              <span className="flex items-center gap-1.5 px-1 py-0.5 text-sm">
                <Icon aria-hidden="true" className="size-4" /> {label}
              </span>
            ),
          }))}
        />
      </SettingsRow>
    </SectionCard>
  );
}
