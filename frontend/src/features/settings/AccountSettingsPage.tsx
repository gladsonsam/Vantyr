import { useAppTheme } from "@/app/providers/useAppTheme";
import { TwoFactorSettings } from "@/features/auth/TwoFactorSettings";
import { AppearanceSettings } from "./AppearanceSettings";

/** What belongs to the signed-in person only; server-wide settings live on the Settings page. */
export function AccountSettingsPage() {
  const { themeMode, changeTheme } = useAppTheme();
  return (
    <div className="flex max-w-2xl flex-col gap-6">
      <AppearanceSettings themeMode={themeMode} onThemeChange={changeTheme} />
      <TwoFactorSettings />
    </div>
  );
}
